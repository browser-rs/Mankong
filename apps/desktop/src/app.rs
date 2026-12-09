//! winit application shell with a chrome browser and content tabs.
//!
//! Phase 0 (A4/A5): one winit window, one chrome CEF browser at the top, and
//! two content browsers below it. Only the active content view is visible.

use std::sync::{Arc, Mutex};

use cef::*;
use serde_json::{json, Value};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

use crate::cef_app::MankongApp;
use crate::cef_client::{BrowserState, MankongClient, SharedBrowser};
use crate::pump::{self, Pump};
use crate::UserEvent;

const CHROME_HEIGHT: f64 = 72.0;
const AGENT_WIDTH: f64 = 360.0;

const CHROME_URL: &str = "data:text/html,%3Ctitle%3EMankong%3C%2Ftitle%3E%3Cbody%20style%3D%22margin%3A0%3Bbackground%3Argb(30%2C30%2C30)%3Bcolor%3Awhite%3Bfont-family%3A-apple-system%22%3E%3Cdiv%20style%3D%22height%3A88px%3Bdisplay%3Aflex%3Balign-items%3Acenter%3Bgap%3A8px%3Bpadding%3A0%2012px%22%3E%3Cbutton%3E%26lt%3B%3C%2Fbutton%3E%3Cinput%20placeholder%3D%22Search%20or%20enter%20URL%22%20style%3D%22flex%3A1%3Bheight%3A28px%3Bborder-radius%3A14px%3Bpadding%3A0%2012px%22%3E%3C%2Fdiv%3E%3C%2Fbody%3E";

const CONTENT_B_URL: &str = "data:text/html,%3Ctitle%3ETab%20B%3C%2Ftitle%3E%3Cbody%20style%3D%22margin%3A0%3Bbackground%3Argb(27%2C43%2C58)%3Bcolor%3Awhite%3Bfont-family%3A-apple-system%22%3E%3Ch1%3ETab%20B%3C%2Fh1%3E%3Cinput%20placeholder%3D%22IME%20test%22%3E%3C%2Fbody%3E";

const NEW_TAB_URL: &str = concat!(
    "data:text/html;base64,",
    "PCFkb2N0eXBlIGh0bWw+CjxodG1sPjxoZWFkPjxtZXRhIGNoYXJzZXQ9InV0Zi04Ij48dGl0bGU+TmV3IFRhYjwvdGl0bGU+",
    "CjxzdHlsZT4KaHRtbCxib2R5e2hlaWdodDoxMDAlO21hcmdpbjowfQpib2R5e2JhY2tncm91bmQ6IzFiMWIxZTtjb2xvcjoj",
    "ZWRlZGYxO2ZvbnQtZmFtaWx5Oi1hcHBsZS1zeXN0ZW0sQmxpbmtNYWNTeXN0ZW1Gb250LCJTZWdvZSBVSSIsc2Fucy1zZXJp",
    "Zn0KLndyYXB7cG9zaXRpb246Zml4ZWQ7aW5zZXQ6MDtkaXNwbGF5OmZsZXg7YWxpZ24taXRlbXM6Y2VudGVyO2p1c3RpZnkt",
    "Y29udGVudDpjZW50ZXJ9Ci5jYXJke3RleHQtYWxpZ246Y2VudGVyfQoubG9nb3t3aWR0aDozNHB4O2hlaWdodDozNHB4O21h",
    "cmdpbjowIGF1dG8gMTJweDtib3JkZXI6MXB4IHNvbGlkICMzYTNhNDA7Ym9yZGVyLXJhZGl1czo4cHg7ZGlzcGxheTpncmlk",
    "O3BsYWNlLWl0ZW1zOmNlbnRlcjtmb250LXNpemU6MTRweDtmb250LXdlaWdodDo2MDA7Y29sb3I6I2M5YzlkMTtiYWNrZ3Jv",
    "dW5kOiMyMzIzMjd9Cmgxe21hcmdpbjowO2ZvbnQtc2l6ZToxNHB4O2ZvbnQtd2VpZ2h0OjYwMH0KcHttYXJnaW46NXB4IDAg",
    "MDtmb250LXNpemU6MTEuNXB4O2NvbG9yOiM3Nzc3N2Z9Cjwvc3R5bGU+PC9oZWFkPgo8Ym9keT48ZGl2IGNsYXNzPSJ3cmFw",
    "Ij48ZGl2IGNsYXNzPSJjYXJkIj48ZGl2IGNsYXNzPSJsb2dvIj5NPC9kaXY+PGgxPk1hbmtvbmc8L2gxPjxwPk5ldyBUYWI8",
    "L3A+PC9kaXY+PC9kaXY+PC9ib2R5PjwvaHRtbD4=",
);

struct Pane {
    state: SharedBrowser,
    /// Keeps the CEF client alive; CEF may not retain it for us.
    _client: Option<cef::Client>,
}

#[derive(Clone, Copy)]
struct PaneLayout {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

pub struct DesktopApp {
    args: cef::args::Args,
    pump: Pump,
    proxy: EventLoopProxy<UserEvent>,
    window: Option<Window>,
    chrome: Option<Pane>,
    contents: Vec<Pane>,
    agent_pane: Option<Pane>,
    active: usize,
    cef_app: Option<cef::App>,
    cef_initialized: bool,
    runtime: tokio::runtime::Runtime,
    chrome_url: String,
    chrome_bridge: Option<crate::chrome_server::ChromeBridge>,
    agent_open: bool,
    agent_running: bool,
    agent_cancel: Option<mk_agent::CancelToken>,
    autoswitch_started: bool,
    #[cfg(target_os = "macos")]
    pump_timer: Option<core_foundation::runloop::CFRunLoopTimer>,
}

impl DesktopApp {
    pub fn new(args: cef::args::Args, pump: Pump, proxy: EventLoopProxy<UserEvent>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("failed to create tokio runtime");

        let (chrome_url, chrome_bridge) =
            match crate::chrome_server::start(proxy.clone(), runtime.handle()) {
                Ok(bridge) => (bridge.url.clone(), Some(bridge)),
                Err(error) => {
                    tracing::warn!(%error, "failed to start chrome UI server; using placeholder");
                    (CHROME_URL.to_string(), None)
                }
            };

        Self {
            args,
            pump,
            proxy,
            window: None,
            chrome: None,
            contents: Vec::new(),
            agent_pane: None,
            active: 0,
            cef_app: None,
            cef_initialized: false,
            runtime,
            chrome_url,
            chrome_bridge,
            agent_open: false,
            agent_running: false,
            agent_cancel: None,
            autoswitch_started: false,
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

        if !self.autoswitch_started {
            self.autoswitch_started = true;
            if let Ok(value) = std::env::var("MANKONG_AUTOSWITCH_MS") {
                if let Ok(interval) = value.parse::<u64>() {
                    let proxy = self.proxy.clone();
                    std::thread::spawn(move || loop {
                        std::thread::sleep(std::time::Duration::from_millis(interval));
                        if proxy.send_event(UserEvent::NextTab).is_err() {
                            break;
                        }
                    });
                }
            }
        }
    }

    fn window_dip_size(&self) -> (f64, f64) {
        let Some(window) = self.window.as_ref() else {
            return (1280.0, 800.0);
        };
        let size = window.inner_size();
        let scale = window.scale_factor();
        (
            (size.width as f64 / scale).max(1.0),
            (size.height as f64 / scale).max(1.0),
        )
    }

    fn create_panes(&mut self) {
        if self.chrome.is_some() || !self.contents.is_empty() {
            return;
        }

        let (width, height) = self.window_dip_size();
        self.chrome = Some(self.create_pane(
            &self.chrome_url,
            PaneLayout {
                x: 0.0,
                y: 0.0,
                width,
                height: CHROME_HEIGHT,
            },
            false,
            None,
        ));

        let content_height = (height - CHROME_HEIGHT).max(1.0);
        let urls = [
            std::env::var("MANKONG_URL").unwrap_or_else(|_| "https://example.com/".to_string()),
            CONTENT_B_URL.to_string(),
        ];

        for (index, url) in urls.iter().enumerate() {
            let hidden = index != self.active;
            self.contents.push(self.create_pane(
                url,
                PaneLayout {
                    x: 0.0,
                    y: CHROME_HEIGHT,
                    width,
                    height: content_height,
                },
                hidden,
                Some(index),
            ));
        }

        tracing::info!(
            width,
            height,
            tabs = self.contents.len(),
            "created chrome and content browsers"
        );
        self.publish_chrome_state();

        if std::env::var("MANKONG_AGENT_OPEN").is_ok() {
            self.set_agent_open(true);
        }

        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(800));
            let _ = proxy.send_event(UserEvent::FocusChrome);
        });

        if std::env::var("MANKONG_CDP_SMOKE").is_ok() {
            let proxy = self.proxy.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(2500));
                let _ = proxy.send_event(UserEvent::CdpSmoke);
            });
        }

        if std::env::var("MANKONG_AGENT_TASK").is_ok() {
            let proxy = self.proxy.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(2500));
                let _ = proxy.send_event(UserEvent::RunAgent);
            });
        }
    }

    fn create_pane(&self, url: &str, layout: PaneLayout, hidden: bool, tab: Option<usize>) -> Pane {
        let window = self.window.as_ref().expect("window");
        let parent = raw_parent(window);

        // CEF's SetAsChild bounds use a top-left origin; our layout values use
        // the same convention. Native resize calls use the same origin.
        let window_info = cef::WindowInfo {
            runtime_style: cef::RuntimeStyle::ALLOY,
            ..Default::default()
        }
        .set_as_child(
            parent,
            &cef::Rect {
                x: layout.x.round() as i32,
                y: layout.y.round() as i32,
                width: layout.width.round().max(1.0) as i32,
                height: layout.height.round().max(1.0) as i32,
            },
        );

        let state: SharedBrowser = Arc::new(Mutex::new(BrowserState {
            pending_url: url.to_string(),
            hidden,
            tab,
            cdp_runtime: Some(self.runtime.handle().clone()),
            ..Default::default()
        }));

        let mut client = MankongClient::new(Arc::clone(&state), self.proxy.clone());
        let cef_url = cef::CefString::from(url);
        let browser_settings = cef::BrowserSettings::default();

        cef::browser_host_create_browser(
            Some(&window_info),
            Some(&mut client),
            Some(&cef_url),
            Some(&browser_settings),
            None,
            None,
        );

        Pane {
            state,
            _client: Some(client),
        }
    }

    fn resize_browsers(&self) {
        let (width, height) = self.window_dip_size();
        let scale = self
            .window
            .as_ref()
            .map(|window| window.scale_factor())
            .unwrap_or(1.0);

        if let Some(chrome) = self.chrome.as_ref() {
            if let Some(browser) = chrome
                .state
                .lock()
                .expect("browser state poisoned")
                .browser
                .as_ref()
            {
                crate::native_view::set_browser_bounds(
                    browser,
                    height,
                    0.0,
                    0.0,
                    width,
                    CHROME_HEIGHT.min(height),
                    scale,
                );
            }
        }

        let content_height = (height - CHROME_HEIGHT).max(1.0);
        let content_width = if self.agent_open && width > AGENT_WIDTH {
            width - AGENT_WIDTH
        } else {
            width
        };

        for (index, pane) in self.contents.iter().enumerate() {
            if let Some(browser) = pane
                .state
                .lock()
                .expect("browser state poisoned")
                .browser
                .as_ref()
            {
                let hidden = index != self.active;
                crate::native_view::set_browser_bounds(
                    browser,
                    height,
                    0.0,
                    CHROME_HEIGHT,
                    content_width,
                    content_height,
                    scale,
                );
                crate::native_view::set_browser_hidden(browser, hidden);
            }
        }

        if let Some(agent) = self.agent_pane.as_ref() {
            if let Some(browser) = agent
                .state
                .lock()
                .expect("browser state poisoned")
                .browser
                .as_ref()
            {
                crate::native_view::set_browser_bounds(
                    browser,
                    height,
                    content_width,
                    CHROME_HEIGHT,
                    AGENT_WIDTH,
                    content_height,
                    scale,
                );
                crate::native_view::set_browser_hidden(browser, !self.agent_open);
            }
        }

        tracing::debug!(width, height, "resized chrome and content browsers");
    }

    fn switch_content(&mut self, index: usize) {
        if self.contents.is_empty() {
            return;
        }

        let index = index % self.contents.len();
        if index == self.active {
            return;
        }

        let (width, height) = self.window_dip_size();
        let scale = self
            .window
            .as_ref()
            .map(|window| window.scale_factor())
            .unwrap_or(1.0);
        let content_height = (height - CHROME_HEIGHT).max(1.0);
        let content_width = if self.agent_open && width > AGENT_WIDTH {
            width - AGENT_WIDTH
        } else {
            width
        };

        for (i, pane) in self.contents.iter().enumerate() {
            let hidden = i != index;
            pane.state.lock().expect("browser state poisoned").hidden = hidden;

            if let Some(browser) = pane
                .state
                .lock()
                .expect("browser state poisoned")
                .browser
                .as_ref()
            {
                tracing::trace!(tab = i, hidden, "apply tab visibility");
                if hidden {
                    crate::native_view::set_browser_hidden(browser, true);
                } else {
                    crate::native_view::set_browser_bounds(
                        browser,
                        height,
                        0.0,
                        CHROME_HEIGHT,
                        content_width,
                        content_height,
                        scale,
                    );
                    crate::native_view::set_browser_hidden(browser, false);
                    if let Some(host) = browser.host() {
                        host.set_focus(1);
                    }
                }
            }
        }

        self.active = index;
        let title = self.contents[index]
            .state
            .lock()
            .expect("browser state poisoned")
            .title
            .clone();
        if let Some(window) = self.window.as_ref() {
            window.set_title(if title.is_empty() { "Mankong" } else { &title });
        }
        tracing::info!(tab = index, "switched content tab");
        self.publish_chrome_state();
    }

    fn close_all_browsers(&self) {
        for pane in self
            .chrome
            .iter()
            .chain(self.contents.iter())
            .chain(self.agent_pane.iter())
        {
            if let Some(browser) = pane
                .state
                .lock()
                .expect("browser state poisoned")
                .browser
                .as_ref()
            {
                if let Some(host) = browser.host() {
                    host.close_browser(1);
                }
            }
        }
    }

    fn any_browser_open(&self) -> bool {
        self.chrome
            .iter()
            .chain(self.contents.iter())
            .chain(self.agent_pane.iter())
            .any(|pane| {
                pane.state
                    .lock()
                    .expect("browser state poisoned")
                    .browser
                    .is_some()
            })
    }

    fn set_agent_open(&mut self, open: bool) {
        if self.agent_open == open {
            self.publish_chrome_state();
            return;
        }

        self.agent_open = open;

        if open && self.agent_pane.is_none() {
            let (width, height) = self.window_dip_size();
            let content_width = if width > AGENT_WIDTH {
                width - AGENT_WIDTH
            } else {
                width
            };
            let layout = PaneLayout {
                x: content_width,
                y: CHROME_HEIGHT,
                width: AGENT_WIDTH,
                height: (height - CHROME_HEIGHT).max(1.0),
            };
            let url = format!("{}&view=agent", self.chrome_url);
            let pane = self.create_pane(&url, layout, false, None);
            self.agent_pane = Some(pane);

            // The CEF browser is created asynchronously; re-apply layout once
            // it exists.
            let proxy = self.proxy.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                let _ = proxy.send_event(UserEvent::ChromeLayout);
            });
        }

        self.resize_browsers();

        if open {
            if let Some(pane) = self.agent_pane.as_ref() {
                if let Some(browser) = pane
                    .state
                    .lock()
                    .expect("browser state poisoned")
                    .browser
                    .as_ref()
                {
                    if let Some(host) = browser.host() {
                        host.set_focus(1);
                    }
                }
            }
        }

        self.publish_chrome_state();
    }

    fn active_page(&self) -> Option<Arc<mk_host_cef::PageSession>> {
        self.contents.get(self.active).and_then(|pane| {
            pane.state
                .lock()
                .expect("browser state poisoned")
                .cdp_page
                .clone()
        })
    }

    fn create_model(&self) -> Option<Box<dyn mk_agent::Model>> {
        let name = std::env::var("MANKONG_MODEL").unwrap_or_else(|_| {
            if std::env::var("OPENAI_API_KEY").is_ok() {
                "openai".to_string()
            } else if std::env::var("ANTHROPIC_API_KEY").is_ok() {
                "anthropic".to_string()
            } else {
                "scripted".to_string()
            }
        });

        match name.as_str() {
            "openai" => match mk_agent::OpenAiModel::from_env() {
                Ok(model) => Some(Box::new(model)),
                Err(error) => {
                    tracing::warn!(%error, "failed to create OpenAI model");
                    None
                }
            },
            "anthropic" => match mk_agent::AnthropicModel::from_env() {
                Ok(model) => Some(Box::new(model)),
                Err(error) => {
                    tracing::warn!(%error, "failed to create Anthropic model");
                    None
                }
            },
            _ => Some(Box::new(mk_agent::ScriptedModel::default())),
        }
    }

    fn publish_chrome_state(&self) {
        let Some(bridge) = self.chrome_bridge.as_ref() else {
            return;
        };

        let tabs: Vec<serde_json::Value> = self
            .contents
            .iter()
            .enumerate()
            .map(|(index, pane)| {
                let state = pane.state.lock().expect("browser state poisoned");
                let title = if state.title.is_empty() {
                    format!("Tab {}", index + 1)
                } else {
                    state.title.clone()
                };
                json!({
                    "index": index,
                    "title": title,
                    "url": state.url,
                    "loading": state.loading,
                })
            })
            .collect();

        let active_url = tabs
            .get(self.active)
            .and_then(|tab| tab.get("url"))
            .cloned()
            .unwrap_or(serde_json::Value::Null);

        bridge.publish(json!({
            "type": "state",
            "active": self.active,
            "url": active_url,
            "tabs": tabs,
            "agent": self.agent_open,
            "agent_running": self.agent_running,
            "agent_events": bridge.agent_history(),
            "custom_chrome": cfg!(target_os = "macos"),
        }));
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

        // Frameless on macOS: the chrome UI draws its own window controls and
        // declares draggable regions with `-webkit-app-region: drag`.
        #[cfg(target_os = "macos")]
        let attributes = attributes.with_decorations(false).with_transparent(true);

        let window = event_loop
            .create_window(attributes)
            .expect("failed to create winit window");

        #[cfg(target_os = "macos")]
        {
            crate::mac_window::round_corners(&window);
            crate::mac_drag::install(&window);
        }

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
                self.close_all_browsers();
                event_loop.exit();
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.resize_browsers();
            }
            WindowEvent::RedrawRequested => {}
            _ => {}
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::CefReady => {
                tracing::info!("CEF context ready");
                self.create_panes();
            }
            UserEvent::CefWake => {}
            UserEvent::Title { tab, title } => {
                tracing::debug!(tab, active = self.active, %title, "title event");
                if tab == self.active {
                    if let Some(window) = self.window.as_ref() {
                        window.set_title(&title);
                    }
                }
            }
            UserEvent::LoadEnd => tracing::info!("load finished"),
            UserEvent::NextTab => {
                let next = (self.active + 1) % self.contents.len().max(1);
                self.switch_content(next);
            }
            UserEvent::FocusChrome => {
                if let Some(chrome) = self.chrome.as_ref() {
                    if let Some(browser) = chrome
                        .state
                        .lock()
                        .expect("browser state poisoned")
                        .browser
                        .as_ref()
                    {
                        if let Some(host) = browser.host() {
                            host.set_focus(1);
                        }
                        if let Some(frame) = browser.main_frame() {
                            let script =
                                CefString::from("document.querySelector('input')?.focus()");
                            frame.execute_java_script(Some(&script), None, 0);
                        }
                    }
                }
            }
            UserEvent::CdpSmoke => {
                let page = self.contents.first().and_then(|pane| {
                    pane.state
                        .lock()
                        .expect("browser state poisoned")
                        .cdp_page
                        .clone()
                });

                let Some(page) = page else {
                    tracing::warn!("CDP smoke: no content page session yet");
                    return;
                };
                let session = page.cdp().clone();

                self.runtime.spawn(async move {
                    match session
                        .send(
                            "Runtime.evaluate",
                            json!({ "expression": "1+1", "returnByValue": true }),
                        )
                        .await
                    {
                        Ok(value) => tracing::info!(?value, "CDP smoke: 1+1"),
                        Err(error) => tracing::warn!(%error, "CDP smoke: 1+1 failed"),
                    }

                    match session.send("Accessibility.getFullAXTree", json!({})).await {
                        Ok(value) => tracing::info!(
                            nodes = value
                                .get("nodes")
                                .and_then(|nodes| nodes.as_array())
                                .map(Vec::len)
                                .unwrap_or(0),
                            "CDP smoke: AX tree"
                        ),
                        Err(error) => tracing::warn!(%error, "CDP smoke: AX tree failed"),
                    }

                    match page.observe().await {
                        Ok(observation) => {
                            tracing::info!(
                                url = %observation.url,
                                epoch = observation.epoch,
                                elements = observation.elements.len(),
                                text_len = observation.text.len(),
                                ax = observation.ax.len(),
                                "CDP smoke: observe"
                            );

                            let first_ref = observation
                                .elements
                                .first()
                                .map(|element| element.reference.clone());

                            // Observe again: refs must be stable within the same document.
                            let second = page.observe().await;
                            if let (Ok(second), Some(first_ref)) = (&second, &first_ref) {
                                if let Some(second_first) = second.elements.first() {
                                    tracing::info!(
                                        first = ?first_ref,
                                        second = ?second_first.reference,
                                        stable = first_ref == &second_first.reference,
                                        "CDP smoke: ref stability"
                                    );
                                }
                            }

                            let cache_start = std::time::Instant::now();
                            if let Ok(cached) = page.observe_cached().await {
                                tracing::info!(
                                    micros = cache_start.elapsed().as_micros(),
                                    epoch = cached.epoch,
                                    elements = cached.elements.len(),
                                    "CDP smoke: cached observe"
                                );
                            }

                            let link_ref = second
                                .ok()
                                .and_then(|obs| {
                                    obs.elements
                                        .iter()
                                        .find(|element| element.tag == "a")
                                        .map(|element| element.reference.clone())
                                })
                                .or_else(|| {
                                    observation
                                        .elements
                                        .iter()
                                        .find(|element| element.tag == "a")
                                        .map(|element| element.reference.clone())
                                });

                            if let Some(link_ref) = link_ref {
                                let action = mk_page::Action::Click {
                                    element: link_ref.clone(),
                                };
                                match page.act(action).await {
                                    Ok(verdict) => {
                                        tracing::info!(?verdict, "CDP smoke: click verdict")
                                    }
                                    Err(error) => {
                                        tracing::warn!(%error, "CDP smoke: click failed")
                                    }
                                }

                                // Reusing the old ref after navigation must be detected.
                                let stale = mk_page::Action::Click { element: link_ref };
                                match page.act(stale).await {
                                    Ok(verdict) => {
                                        tracing::info!(?verdict, "CDP smoke: stale ref check")
                                    }
                                    Err(error) => {
                                        tracing::warn!(%error, "CDP smoke: stale ref check failed")
                                    }
                                }
                            }
                        }
                        Err(error) => tracing::warn!(%error, "CDP smoke: observe failed"),
                    }
                });
            }
            UserEvent::ChromeCommand(value) => {
                let kind = value
                    .get("type")
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                match kind {
                    "state.request" => self.publish_chrome_state(),
                    "tab.select" => {
                        if let Some(index) = value.get("index").and_then(|value| value.as_u64()) {
                            self.switch_content(index as usize);
                        }
                    }
                    "tab.new" => {
                        let (width, height) = self.window_dip_size();
                        let index = self.contents.len();
                        let pane = self.create_pane(
                            NEW_TAB_URL,
                            PaneLayout {
                                x: 0.0,
                                y: CHROME_HEIGHT,
                                width,
                                height: (height - CHROME_HEIGHT).max(1.0),
                            },
                            true,
                            Some(index),
                        );
                        self.contents.push(pane);
                        self.switch_content(index);

                        // CEF creates the browser asynchronously; re-apply
                        // bounds once it exists.
                        let proxy = self.proxy.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(300));
                            let _ = proxy.send_event(UserEvent::ChromeLayout);
                        });
                    }
                    "tab.close" => {
                        let Some(closed) = value
                            .get("index")
                            .and_then(|value| value.as_u64())
                            .map(|value| value as usize)
                        else {
                            return;
                        };
                        if self.contents.len() <= 1 || closed >= self.contents.len() {
                            return;
                        }

                        let pane = self.contents.remove(closed);
                        let browser = {
                            let mut state = pane.state.lock().expect("browser state poisoned");
                            state.tab = None;
                            state.hidden = true;
                            state.browser.clone()
                        };
                        if let Some(browser) = browser {
                            if let Some(host) = browser.host() {
                                host.close_browser(1);
                            }
                        }
                        drop(pane);

                        if closed < self.active {
                            self.active -= 1;
                        } else if closed == self.active {
                            self.active = closed.min(self.contents.len() - 1);
                        }

                        for (index, pane) in self.contents.iter().enumerate() {
                            pane.state.lock().expect("browser state poisoned").tab = Some(index);
                        }

                        self.resize_browsers();
                        if let Some(pane) = self.contents.get(self.active) {
                            let (browser, title) = {
                                let state = pane.state.lock().expect("browser state poisoned");
                                (state.browser.clone(), state.title.clone())
                            };
                            if let Some(browser) = browser {
                                if let Some(host) = browser.host() {
                                    host.set_focus(1);
                                }
                            }
                            if let Some(window) = self.window.as_ref() {
                                window.set_title(if title.is_empty() { "Mankong" } else { &title });
                            }
                        }
                        tracing::info!(closed, active = self.active, "closed content tab");
                        self.publish_chrome_state();
                    }
                    "navigate" => {
                        if let Some(url) = value.get("url").and_then(|value| value.as_str()) {
                            if let Some(page) = self.active_page() {
                                let session = page.cdp().clone();
                                let url = url.to_string();
                                self.runtime.spawn(async move {
                                    if let Err(error) =
                                        session.send("Page.navigate", json!({ "url": url })).await
                                    {
                                        tracing::warn!(%error, "chrome navigate failed");
                                    }
                                });
                            }
                        }
                    }
                    "command" => {
                        let name = value
                            .get("name")
                            .and_then(|value| value.as_str())
                            .unwrap_or("");
                        if let Some(page) = self.active_page() {
                            let session = page.cdp().clone();
                            let expression = match name {
                                "back" => Some("history.back()"),
                                "forward" => Some("history.forward()"),
                                "reload" => Some("location.reload()"),
                                _ => None,
                            };
                            if let Some(expression) = expression {
                                self.runtime.spawn(async move {
                                    let _ = session
                                        .send(
                                            "Runtime.evaluate",
                                            json!({ "expression": expression }),
                                        )
                                        .await;
                                });
                            }
                        }
                    }
                    "agent.toggle" => {
                        let open = value
                            .get("open")
                            .and_then(|value| value.as_bool())
                            .unwrap_or(false);
                        tracing::info!(open, "chrome UI toggled agent");
                        self.set_agent_open(open);
                    }
                    "agent.ask" => {
                        let Some(task) = value.get("text").and_then(|value| value.as_str()) else {
                            return;
                        };
                        if self.agent_running {
                            tracing::warn!("agent is already running");
                            return;
                        }
                        let Some(page) = self.active_page() else {
                            tracing::warn!("agent: no active page");
                            return;
                        };
                        let Some(model) = self.create_model() else {
                            tracing::warn!("agent: failed to create model");
                            return;
                        };

                        self.agent_running = true;
                        self.publish_chrome_state();
                        if let Some(bridge) = self.chrome_bridge.as_ref() {
                            bridge.record_agent_event(json!({
                                "kind": "user",
                                "text": task,
                            }));
                        }

                        let approval: Arc<dyn mk_tools::ApprovalGate> =
                            match self.chrome_bridge.as_ref() {
                                Some(bridge) => bridge.approvals(),
                                None => Arc::new(mk_tools::AutoApprove),
                            };

                        let context = mk_tools::ToolContext {
                            session: page.cdp().clone(),
                            page: page.clone(),
                            tab: self.active,
                            approval,
                        };
                        let bridge = self.chrome_bridge.clone();
                        let proxy = self.proxy.clone();
                        let task = task.to_string();

                        let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
                        if let Some(forward) = bridge.clone() {
                            self.runtime.spawn(async move {
                                while let Some(event) = event_rx.recv().await {
                                    forward.record_agent_event(
                                        serde_json::to_value(event).unwrap_or(Value::Null),
                                    );
                                }
                            });
                        }

                        let mut agent = mk_agent::Agent::with_events(model, context, 24, event_tx);
                        self.agent_cancel = Some(agent.cancel_token());

                        self.runtime.spawn(async move {
                            if let Err(error) = agent.run(&task).await {
                                if !matches!(error, mk_agent::AgentError::Cancelled) {
                                    tracing::warn!(%error, "agent panel run failed");
                                    if let Some(bridge) = bridge.as_ref() {
                                        bridge.record_agent_event(json!({
                                            "kind": "error",
                                            "message": error.to_string(),
                                        }));
                                    }
                                }
                            }
                            let _ = proxy.send_event(UserEvent::AgentFinished);
                        });
                    }
                    "agent.cancel" => {
                        if let Some(cancel) = self.agent_cancel.as_ref() {
                            cancel.cancel();
                            if let Some(bridge) = self.chrome_bridge.as_ref() {
                                bridge.deny_all_approvals();
                            }
                            tracing::info!("agent cancel requested");
                        }
                    }
                    "window.close" => {
                        self.close_all_browsers();
                        event_loop.exit();
                    }
                    "window.minimize" => {
                        if let Some(window) = self.window.as_ref() {
                            window.set_minimized(true);
                        }
                    }
                    "window.toggle_maximize" => {
                        if let Some(window) = self.window.as_ref() {
                            window.set_maximized(!window.is_maximized());
                        }
                    }
                    other => tracing::debug!(other, "unknown chrome command"),
                }
            }
            UserEvent::ChromeRefresh => self.publish_chrome_state(),
            UserEvent::ChromeLayout => {
                self.resize_browsers();
                self.publish_chrome_state();
            }
            UserEvent::AgentFinished => {
                self.agent_running = false;
                self.agent_cancel = None;
                self.publish_chrome_state();
            }
            UserEvent::RunAgent => {
                let task = std::env::var("MANKONG_AGENT_TASK").unwrap_or_default();
                if task.is_empty() {
                    tracing::warn!("RunAgent without MANKONG_AGENT_TASK");
                    return;
                }

                let page = self.contents.first().and_then(|pane| {
                    pane.state
                        .lock()
                        .expect("browser state poisoned")
                        .cdp_page
                        .clone()
                });
                let Some(page) = page else {
                    tracing::warn!("agent: no content page session");
                    return;
                };

                let context = mk_tools::ToolContext {
                    session: page.cdp().clone(),
                    page: page.clone(),
                    tab: 0,
                    // Headless smoke runs have no UI to answer prompts.
                    approval: Arc::new(mk_tools::AutoApprove),
                };

                let Some(model) = self.create_model() else {
                    tracing::warn!("agent: failed to create model");
                    return;
                };

                tracing::info!(%task, "agent starting");
                self.runtime.spawn(async move {
                    let mut agent = mk_agent::Agent::new(model, context, 12);
                    match agent.run(&task).await {
                        Ok(outcome) => {
                            for step in &outcome.steps {
                                tracing::info!(
                                    tool = %step.tool,
                                    ok = step.result.is_ok(),
                                    "agent step"
                                );
                            }
                            tracing::info!(
                                summary = %outcome.summary,
                                steps = outcome.steps.len(),
                                "agent finished"
                            );
                        }
                        Err(error) => tracing::warn!(%error, "agent failed"),
                    }
                });
            }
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

        let browser_open = self.any_browser_open();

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
        RawWindowHandle::Win32(handle) => cef::sys::HWND(handle.hwnd.get() as *mut _),
        other => panic!("unsupported Windows raw window handle: {other:?}"),
    }
}

#[cfg(target_os = "linux")]
fn raw_parent(window: &Window) -> cef::sys::cef_window_handle_t {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    match window.window_handle().expect("window handle").as_raw() {
        RawWindowHandle::Xlib(handle) => handle.window as cef::sys::cef_window_handle_t,
        RawWindowHandle::Wayland(_) => panic!("CEF windowed mode requires X11/XWayland on Linux"),
        other => panic!("unsupported Linux raw window handle: {other:?}"),
    }
}
