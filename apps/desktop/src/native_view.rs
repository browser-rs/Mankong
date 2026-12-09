//! Platform-specific native view bounds for CEF child browsers.
//!
//! CEF creates a native child view; resizing the parent does not resize it
//! automatically. These helpers set the child bounds and notify CEF.

/// Set a child browser view to `(x, y_from_top, width, height)` in DIPs.
#[cfg(target_os = "macos")]
pub fn set_browser_bounds(
    browser: &cef::Browser,
    _parent_height: f64,
    x: f64,
    y_from_top: f64,
    width: f64,
    height: f64,
) {
    use cef::{ImplBrowser, ImplBrowserHost};
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    let Some(host) = browser.host() else {
        return;
    };

    let view = host.window_handle() as *mut AnyObject;
    if view.is_null() {
        return;
    }

    // Winit's content view is flipped (top-left origin), matching our layout
    // values. Do not convert to AppKit's usual bottom-left origin here.
    let frame = NSRect::new(NSPoint::new(x, y_from_top), NSSize::new(width, height));

    // SAFETY: CEF's window handle is an NSView on macOS, and this runs on the
    // main thread. The browser is kept alive by the caller's BrowserState.
    unsafe {
        let _: () = msg_send![view, setFrame: frame];
        let actual: NSRect = msg_send![view, frame];
        tracing::trace!(
            ?view,
            requested = ?frame,
            actual = ?actual,
            "set CEF view frame"
        );
    }

    host.was_resized();
}

#[cfg(not(target_os = "macos"))]
pub fn set_browser_bounds(
    _browser: &cef::Browser,
    _parent_height: f64,
    _x: f64,
    _y_from_top: f64,
    _width: f64,
    _height: f64,
) {
    // A4 on Windows/Linux: SetWindowPos / XMoveResizeWindow will be added with
    // their platform spikes.
}

/// Hide/show a child browser view and notify CEF.
#[cfg(target_os = "macos")]
pub fn set_browser_hidden(browser: &cef::Browser, hidden: bool) {
    use cef::{ImplBrowser, ImplBrowserHost};
    use objc2::msg_send;
    use objc2::runtime::AnyObject;

    let Some(host) = browser.host() else {
        return;
    };
    let view = host.window_handle() as *mut AnyObject;
    if view.is_null() {
        return;
    }

    // Notify CEF first, then hide the native view; CEF may update visibility
    // as part of `was_hidden`.
    host.was_hidden(i32::from(hidden));

    // SAFETY: CEF's window handle is an NSView on macOS, accessed on the main
    // thread while the browser is alive.
    unsafe {
        let _: () = msg_send![view, setHidden: hidden];
    }
}

#[cfg(not(target_os = "macos"))]
pub fn set_browser_hidden(_browser: &cef::Browser, _hidden: bool) {
    // Platform-specific hide/show follows with the Windows/Linux spikes.
}
