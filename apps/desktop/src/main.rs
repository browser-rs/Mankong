//! Mankong desktop entry point.
//!
//! CEF launches the same executable for renderer/GPU/utility processes. The
//! helper branch must run before winit or any window is created.

#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

mod app;
mod cef_app;
mod cef_client;
mod chrome_server;
#[cfg(target_os = "macos")]
mod mac_app;
#[cfg(target_os = "macos")]
mod mac_drag;
#[cfg(target_os = "macos")]
mod mac_pump;
#[cfg(target_os = "macos")]
mod mac_window;
mod native_view;
mod pump;

use tracing_subscriber::EnvFilter;

use cef::ImplCommandLine;

/// Events sent from CEF callbacks to the winit event loop.
#[derive(Debug, Clone)]
pub enum UserEvent {
    CefReady,
    CefWake,
    Title { tab: usize, title: String },
    LoadEnd,
    NextTab,
    FocusChrome,
    CdpSmoke,
    RunAgent,
    AgentFinished,
    ChromeCommand(serde_json::Value),
    ChromeRefresh,
    ChromeLayout,
}

fn main() {
    init_tracing();

    #[cfg(target_os = "macos")]
    let _cef_library = {
        let exe = std::env::current_exe().expect("current executable path");
        let loader = cef::library_loader::LibraryLoader::new(&exe, false);
        assert!(loader.load(), "failed to load the CEF framework");
        loader
    };

    // Initialize the CEF API hash before any other CEF call.
    let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);

    let args = cef::args::Args::new();
    let Some(command_line) = args.as_cmd_line() else {
        eprintln!("failed to parse command line");
        std::process::exit(1);
    };

    let type_switch = cef::CefString::from("type");
    let is_browser_process = command_line.has_switch(Some(&type_switch)) != 1;

    // Renderer/GPU/utility processes are handled by CEF and must return before
    // winit is initialized.
    let execute_result =
        cef::execute_process(Some(args.as_main_args()), None, std::ptr::null_mut());

    if !is_browser_process {
        assert!(execute_result >= 0, "CEF helper process failed to execute");
        return;
    }

    assert_eq!(
        execute_result, -1,
        "browser process must not be handled by CefExecuteProcess"
    );

    #[cfg(target_os = "macos")]
    mac_app::install();

    app::run(args);
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}
