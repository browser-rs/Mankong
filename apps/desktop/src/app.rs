//! winit application shell around a single CEF content browser.
//!
//! Phase 0 (A1/A2) deliberately stops here: one window, one child browser,
//! external CEF message pump. Tabs and the chrome UI come next.

use std::sync::{Arc, Mutex};

use cef::*;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

use crate::cef_app::MankongApp;
use crate::cef_client::{BrowserState, MankongClient, SharedBrowser};
use crate::pump::{self, Pump};
use crate::UserEvent;

pub struct DesktopApp {
    args: cef::args::Args,
    pump: Pump,
    proxy: EventLoopProxy<UserEvent>,
    window: Option<Window>,
    browser: SharedBrowser,
    client: Option<cef::Client>,
    cef_app: Option<cef::App>,
    cef_initialized: bool,
    #[cfg(target_os = "macos")]
    pump_timer: Option<core_foundation::runloop::CFRunLoopTimer>,
}

impl DesktopApp {
    pub fn new(args: cef::args::Args, pump: Pump, proxy: EventLoopProxy<UserEvent>) -> Self {
        Self {
            args,
            pump,
            proxy,
            window: None,
            browser: Arc::new(Mutex::new(BrowserState::default())),
            client: None,
            cef_app: None,
            cef_initialized: false,
            #[cfg(target_os = "macos")]
            pump_timer: None,
        }
    }

    fn initialize_cef(&mut self) {
        if self.cef_initialized {
            return;
        }

        let cache_dir = std::env::current_dir()
            .unwrap_or_else(|_| std::env::temp_dir())
            .join("target")
            .join("cef-profile");
        let _ = std::fs::create_dir_all(&cache_dir);
        let cache_dir = cache_dir.to_string_lossy().to_string();

        let settings = cef::Settings {
            // The winit event loop owns the main thread; CEF must not block it.
            external_message_pump: 1,
            // Never disable the Chromium sandbox in a browser.
            no_sandbox: 0,
            windowless_rendering_enabled: 0,
            // Keep the development profile inside the repo instead of the
            // shared default cache, which can trigger Chromium's process
            // singleton warning and keychain prompts.
            root_cache_path: cef::CefString::from(cache_dir.as_str()),
            cache_path: cef::CefString::from(cache_dir.as_str()),
            persist_session_cookies: 0,
            ..Default::default()
        };

        let mut app = MankongApp::new(Arc::clone(&self.pump), self.proxy.clone());
        let main_args = self.args.as_main_args();
        let result = cef::initialize(
            Some(main_args),
            Some(&settings),
            Some(&mut app),
            std::ptr::null_mut(),
        );
        assert_eq!(result, 1, "CefInitialize failed");

        self.cef_app = Some(app);
        self.cef_initialized = true;
        tracing::info!("CEF initialized");

        #[cfg(target_os = "macos")]
        {
            self.pump_timer = Some(crate::mac_pump::start(Arc::clone(&self.pump)));
        }
    }

    fn create_browser(&mut self) {
        let Some(window) = self.window.as_ref() else {
            return;
        };

        let parent = raw_parent(window);
        let size = window.inner_size();
        let scale = window.scale_factor();
        let width = (size.width as f64 / scale).round().max(1.0) as i32;
        let height = (size.height as f64 / scale).round().max(1.0) as i32;

        let window_info = cef::WindowInfo {
            // Content-only: we draw our own chrome UI later.
            runtime_style: cef::RuntimeStyle::ALLOY,
            ..Default::default()
        }
        .set_as_child(
            parent,
            &cef::Rect {
                x: 0,
                y: 0,
                width,
                height,
            },
        );

        let mut client = MankongClient::new(Arc::clone(&self.browser), self.proxy.clone());
        let url =
            std::env::var("MANKONG_URL").unwrap_or_else(|_| "https://example.com/".to_string());
        tracing::info!(%url, parent = ?parent, "creating child CEF browser");
        {
            let mut state = self.browser.lock().expect("browser state poisoned");
            state.pending_url = url.clone();
        }
        let url = cef::CefString::from(url.as_str());
        let browser_settings = cef::BrowserSettings::default();

        cef::browser_host_create_browser(
            Some(&window_info),
            Some(&mut client),
            Some(&url),
            Some(&browser_settings),
            None,
            None,
        );

        // Keep the client alive for the lifetime of the browser. CEF may not
        // retain it for us; dropping it would silence load/display callbacks.
        self.client = Some(client);

        tracing::info!(width, height, scale, "created child CEF browser");
    }
}

impl ApplicationHandler<UserEvent> for DesktopApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let attributes = Window::default_attributes()
            .with_title("Mankong")
            .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 800.0));

        let window = event_loop
            .create_window(attributes)
            .expect("failed to create winit window");
        self.window = Some(window);

        self.initialize_cef();

        if let Some(window) = self.window.as_ref() {
            window.request_redraw();
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => {
                if let Some(browser) = self
                    .browser
                    .lock()
                    .expect("browser state poisoned")
                    .browser
                    .as_ref()
                {
                    if let Some(host) = browser.host() {
                        host.close_browser(1);
                    }
                }
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                // A4 will resize the native child window and notify CEF.
                tracing::debug!(?size, "window resized (child resize pending)");
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                tracing::debug!(scale_factor, "scale factor changed");
            }
            WindowEvent::RedrawRequested => {}
            _ => {}
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::CefReady => {
                tracing::info!("CEF context ready");
                self.create_browser();
            }
            UserEvent::CefWake => {}
            UserEvent::Title(title) => {
                if let Some(window) = self.window.as_ref() {
                    window.set_title(&title);
                }
            }
            UserEvent::LoadEnd => tracing::info!("load finished"),
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // On macOS CEF is pumped by `mac_pump`: a CFRunLoopTimer outside the
        // winit event handler. Pumping here would run a nested AppKit loop and
        // trip winit's re-entrancy guard.
        #[cfg(not(target_os = "macos"))]
        if self.cef_initialized {
            let start = std::time::Instant::now();
            let requested = pump::should_pump(&self.pump);
            let idle = pump::idle_due(&self.pump, std::time::Duration::from_millis(8));
            let max_slices = if requested { 4 } else { 1 };
            let mut slices = 0;

            while slices < max_slices
                && start.elapsed() < std::time::Duration::from_millis(4)
                && (requested || idle)
            {
                cef::do_message_loop_work();
                pump::note_pump(&self.pump);
                slices += 1;
                if !requested {
                    break;
                }
            }

            event_loop.set_control_flow(ControlFlow::WaitUntil(
                std::time::Instant::now() + std::time::Duration::from_millis(8),
            ));
            return;
        }

        event_loop.set_control_flow(ControlFlow::Wait);
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        #[cfg(target_os = "macos")]
        if let Some(timer) = self.pump_timer.take() {
            crate::mac_pump::stop(&timer);
        }

        let browser_open = self
            .browser
            .lock()
            .expect("browser state poisoned")
            .browser
            .is_some();

        if self.cef_initialized && !browser_open {
            cef::shutdown();
            tracing::info!("CEF shut down");
        } else if browser_open {
            // The process is exiting; leave CEF teardown to the OS rather than
            // calling shutdown while a browser is still alive.
            tracing::warn!("exiting with an open CEF browser; skipping CefShutdown");
        }
    }
}

pub fn run(args: cef::args::Args) {
    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .expect("failed to create winit event loop");
    let proxy = event_loop.create_proxy();
    let pump = pump::new_pump();
    let mut app = DesktopApp::new(args, pump, proxy);

    event_loop.set_control_flow(ControlFlow::Wait);
    event_loop
        .run_app(&mut app)
        .expect("winit event loop failed");
}

#[cfg(target_os = "macos")]
fn raw_parent(window: &Window) -> cef::sys::cef_window_handle_t {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    match window.window_handle().expect("window handle").as_raw() {
        RawWindowHandle::AppKit(handle) => handle.ns_view.as_ptr(),
        other => panic!("unsupported macOS raw window handle: {other:?}"),
    }
}

#[cfg(target_os = "windows")]
fn raw_parent(window: &Window) -> cef::sys::cef_window_handle_t {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    match window.window_handle().expect("window handle").as_raw() {
        RawWindowHandle::Win32(handle) => handle.hwnd.get() as *mut std::ffi::c_void,
        other => panic!("unsupported Windows raw window handle: {other:?}"),
    }
}

#[cfg(target_os = "linux")]
fn raw_parent(window: &Window) -> cef::sys::cef_window_handle_t {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    match window.window_handle().expect("window handle").as_raw() {
        RawWindowHandle::Xlib(handle) => handle.window as cef::sys::cef_window_handle_t,
        RawWindowHandle::Wayland(_) => {
            panic!("CEF windowed mode requires X11/XWayland on Linux")
        }
        other => panic!("unsupported Linux raw window handle: {other:?}"),
    }
}
