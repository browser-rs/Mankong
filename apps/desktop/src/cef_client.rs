//! CEF client handlers for the first browser tab.
//!
//! Phase 0 keeps a single content browser. The tab manager will own multiple
//! clients later; the handler shape stays the same.

use std::sync::{Arc, Mutex};

use cef::*;
use winit::event_loop::EventLoopProxy;

use crate::UserEvent;

#[derive(Default)]
pub struct BrowserState {
    pub browser: Option<Browser>,
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub pending_url: String,
    pub hidden: bool,
    /// `Some(index)` for content tabs, `None` for the chrome UI browser.
    pub tab: Option<usize>,
    /// Draggable chrome regions reported by the renderer (CSS app-region).
    #[cfg(target_os = "macos")]
    pub drag_regions: Vec<DragRect>,
    /// Runtime used to spawn the CDP actor when the browser is created.
    pub cdp_runtime: Option<tokio::runtime::Handle>,
    /// Keeps the CDP observer/registration alive on the UI side.
    pub cdp: Option<mk_host_cef::CdpBinding>,
    /// Persistent page session: stable refs, epoch, observation cache.
    pub cdp_page: Option<Arc<mk_host_cef::PageSession>>,
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, Default)]
pub struct DragRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub draggable: bool,
}

pub type SharedBrowser = Arc<Mutex<BrowserState>>;

wrap_client! {
    pub struct MankongClient {
        state: SharedBrowser,
        proxy: EventLoopProxy<UserEvent>,
    }

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(MankongLifeSpanHandler::new(
                Arc::clone(&self.state),
            ))
        }

        fn load_handler(&self) -> Option<LoadHandler> {
            Some(MankongLoadHandler::new(
                Arc::clone(&self.state),
                self.proxy.clone(),
            ))
        }

        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(MankongDisplayHandler::new(
                Arc::clone(&self.state),
                self.proxy.clone(),
            ))
        }

        #[cfg(target_os = "macos")]
        fn drag_handler(&self) -> Option<DragHandler> {
            Some(MankongDragHandler::new(Arc::clone(&self.state)))
        }
    }
}

wrap_life_span_handler! {
    struct MankongLifeSpanHandler {
        state: SharedBrowser,
    }

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                let handle = browser
                    .host()
                    .map(|host| host.window_handle())
                    .unwrap_or_default();
                let runtime_style = browser
                    .host()
                    .map(|host| format!("{:?}", host.runtime_style()))
                    .unwrap_or_default();
                tracing::info!(?handle, %runtime_style, "browser created");

                let (pending_url, hidden, tab, runtime) = {
                    let state = self.state.lock().expect("browser state poisoned");
                    (
                        state.pending_url.clone(),
                        state.hidden,
                        state.tab,
                        state.cdp_runtime.clone(),
                    )
                };

                if !pending_url.is_empty() {
                    if let Some(frame) = browser.main_frame() {
                        let url = CefString::from(pending_url.as_str());
                        tracing::info!(%pending_url, "forcing initial navigation");
                        frame.load_url(Some(&url));
                    }
                }

                if hidden {
                    crate::native_view::set_browser_hidden(browser, true);
                }

                if let Some(runtime) = runtime {
                    match mk_host_cef::CdpSession::attach(browser, &runtime, tab) {
                        Ok(binding) => {
                            let session = binding.session.clone();
                            let page = Arc::new(mk_host_cef::PageSession::new(session.clone()));
                            {
                                let mut state = self.state.lock().expect("browser state poisoned");
                                state.cdp = Some(binding);
                                state.cdp_page = Some(page);
                            }
                            runtime.spawn(async move {
                                session.enable_default_domains().await;
                            });
                            tracing::info!(?tab, "CDP session attached");
                        }
                        Err(error) => {
                            tracing::warn!(?tab, %error, "failed to attach CDP session");
                        }
                    }
                }

                self.state
                    .lock()
                    .expect("browser state poisoned")
                    .browser = Some(browser.clone());
            }
        }

        fn do_close(&self, _browser: Option<&mut Browser>) -> i32 {
            // Allow the native window close to proceed.
            0
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            let mut state = self.state.lock().expect("browser state poisoned");
            state.browser = None;
            state.cdp = None;
            state.cdp_page = None;
        }
    }
}

wrap_load_handler! {
    struct MankongLoadHandler {
        state: SharedBrowser,
        proxy: EventLoopProxy<UserEvent>,
    }

    impl LoadHandler {
        fn on_load_start(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _transition_type: TransitionType,
        ) {
            let url = frame
                .map(|frame| CefString::from(&frame.url()).to_string())
                .unwrap_or_default();
            tracing::info!(%url, "page load started");
        }

        fn on_loading_state_change(
            &self,
            _browser: Option<&mut Browser>,
            is_loading: i32,
            _can_go_back: i32,
            _can_go_forward: i32,
        ) {
            self.state
                .lock()
                .expect("browser state poisoned")
                .loading = is_loading != 0;
            let _ = self.proxy.send_event(UserEvent::ChromeRefresh);
        }

        fn on_load_end(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            http_status_code: i32,
        ) {
            tracing::info!(status = http_status_code, "page load finished");

            let is_chrome = self
                .state
                .lock()
                .expect("browser state poisoned")
                .tab
                .is_none();
            if is_chrome {
                if let Some(frame) = frame {
                    if frame.is_main() != 0 {
                        let script = CefString::from(
                            "document.querySelector('input')?.focus()",
                        );
                        frame.execute_java_script(Some(&script), None, 0);
                    }
                }
            }

            let _ = self.proxy.send_event(UserEvent::LoadEnd);
            let _ = self.proxy.send_event(UserEvent::ChromeRefresh);
        }

        fn on_load_error(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            error_code: Errorcode,
            error_text: Option<&CefString>,
            failed_url: Option<&CefString>,
        ) {
            tracing::warn!(
                ?error_code,
                error = error_text.map(CefString::to_string).unwrap_or_default(),
                url = failed_url.map(CefString::to_string).unwrap_or_default(),
                "page load failed"
            );
        }
    }
}

wrap_display_handler! {
    struct MankongDisplayHandler {
        state: SharedBrowser,
        proxy: EventLoopProxy<UserEvent>,
    }
    impl DisplayHandler {
        fn on_address_change(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            let url = url.map(CefString::to_string).unwrap_or_default();
            self.state
                .lock()
                .expect("browser state poisoned")
                .url = url.clone();
            tracing::info!(%url, "address changed");
            let _ = self.proxy.send_event(UserEvent::ChromeRefresh);
        }

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            let title = title.map(CefString::to_string).unwrap_or_default();
            let tab = {
                let mut state = self.state.lock().expect("browser state poisoned");
                state.title = title.clone();
                state.tab
            };
            if let Some(tab) = tab {
                let _ = self.proxy.send_event(UserEvent::Title { tab, title });
            }
            let _ = self.proxy.send_event(UserEvent::ChromeRefresh);
        }
    }
}

#[cfg(target_os = "macos")]
wrap_drag_handler! {
    struct MankongDragHandler {
        state: SharedBrowser,
    }

    impl DragHandler {
        fn on_draggable_regions_changed(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            regions: Option<&[DraggableRegion]>,
        ) {
            let is_chrome = self
                .state
                .lock()
                .expect("browser state poisoned")
                .tab
                .is_none();
            if !is_chrome {
                return;
            }

            let region_count = regions.unwrap_or(&[]).len();
            tracing::debug!(count = region_count, "chrome drag regions changed");

            let rects: Vec<DragRect> = regions
                .unwrap_or(&[])
                .iter()
                .map(|region| DragRect {
                    x: f64::from(region.bounds.x),
                    y: f64::from(region.bounds.y),
                    width: f64::from(region.bounds.width),
                    height: f64::from(region.bounds.height),
                    draggable: region.draggable != 0,
                })
                .collect();

            tracing::info!(count = rects.len(), ?rects, "chrome drag regions changed");
            self.state
                .lock()
                .expect("browser state poisoned")
                .drag_regions = rects.clone();

            #[cfg(target_os = "macos")]
            crate::mac_drag::set_regions(rects);
        }
    }
}
