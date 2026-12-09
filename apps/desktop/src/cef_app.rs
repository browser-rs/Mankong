//! CEF `App` and `BrowserProcessHandler` wiring.

use std::sync::Arc;

use cef::*;
use winit::event_loop::EventLoopProxy;

use crate::pump::{self, Pump};
use crate::UserEvent;

wrap_browser_process_handler! {
    pub struct MankongBrowserProcessHandler {
        pump: Pump,
        proxy: EventLoopProxy<UserEvent>,
    }

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            let _ = self.proxy.send_event(UserEvent::CefReady);
        }

        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            tracing::debug!(delay_ms, "CEF schedule pump");
            pump::schedule(&self.pump, delay_ms);
            let _ = self.proxy.send_event(UserEvent::CefWake);
        }
    }
}

wrap_app! {
    pub struct MankongApp {
        pump: Pump,
        proxy: EventLoopProxy<UserEvent>,
    }

    impl App {
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(MankongBrowserProcessHandler::new(
                Arc::clone(&self.pump),
                self.proxy.clone(),
            ))
        }

        fn on_before_command_line_processing(
            &self,
            _process_type: Option<&CefString>,
            command_line: Option<&mut CommandLine>,
        ) {
            if let Some(command_line) = command_line {
                // Alloy style: no built-in Chrome toolbar. Mankong draws its own
                // chrome UI.
                command_line.append_switch(Some(&CefString::from("use-alloy-style")));

                // Avoid the macOS keychain prompt during development. Release
                // builds keep the OS secret store.
                if cfg!(debug_assertions) {
                    command_line.append_switch(Some(&CefString::from("use-mock-keychain")));
                    command_line.append_switch(Some(&CefString::from(
                        "disable-background-networking",
                    )));
                    // CI/headless-ish macOS sessions can have an unstable GPU
                    // process; software compositing is the stable dev default.
                    command_line.append_switch(Some(&CefString::from("disable-gpu")));
                }
            }
        }
    }
}
