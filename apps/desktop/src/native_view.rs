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
    _scale_factor: f64,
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
    }

    host.was_resized();
}

#[cfg(target_os = "windows")]
pub fn set_browser_bounds(
    browser: &cef::Browser,
    _parent_height: f64,
    x: f64,
    y_from_top: f64,
    width: f64,
    height: f64,
    scale_factor: f64,
) {
    use cef::{ImplBrowser, ImplBrowserHost};
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};

    let Some(host) = browser.host() else {
        return;
    };
    let hwnd = host.window_handle();
    if hwnd.0.is_null() {
        return;
    }

    let scale = if scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    // SAFETY: hwnd is a live CEF-owned HWND on the UI thread.
    unsafe {
        SetWindowPos(
            hwnd.0 as _,
            std::ptr::null_mut(),
            (x * scale).round() as i32,
            (y_from_top * scale).round() as i32,
            (width * scale).round().max(1.0) as i32,
            (height * scale).round().max(1.0) as i32,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    host.was_resized();
}

#[cfg(target_os = "linux")]
pub fn set_browser_bounds(
    browser: &cef::Browser,
    _parent_height: f64,
    x: f64,
    y_from_top: f64,
    width: f64,
    height: f64,
    _scale_factor: f64,
) {
    use cef::{ImplBrowser, ImplBrowserHost};

    let Some(host) = browser.host() else {
        return;
    };
    let window = host.window_handle();
    if window == 0 {
        return;
    }

    let display = cef::get_xdisplay();
    if display.is_null() {
        return;
    }
    let Ok(xlib) = x11_dl::xlib::Xlib::open() else {
        return;
    };

    // SAFETY: display/window are owned by CEF on the UI thread.
    unsafe {
        (xlib.XMoveResizeWindow)(
            display as *mut _,
            window,
            x.round() as i32,
            y_from_top.round() as i32,
            width.round().max(1.0) as u32,
            height.round().max(1.0) as u32,
        );
    }
    host.was_resized();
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

#[cfg(target_os = "windows")]
pub fn set_browser_hidden(browser: &cef::Browser, hidden: bool) {
    use cef::{ImplBrowser, ImplBrowserHost};
    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE, SW_SHOW};

    let Some(host) = browser.host() else {
        return;
    };
    let hwnd = host.window_handle();
    if hwnd.0.is_null() {
        return;
    }

    host.was_hidden(i32::from(hidden));
    // SAFETY: hwnd is a live CEF-owned HWND on the UI thread.
    unsafe {
        ShowWindow(hwnd.0 as _, if hidden { SW_HIDE } else { SW_SHOW });
    }
}

#[cfg(target_os = "linux")]
pub fn set_browser_hidden(browser: &cef::Browser, hidden: bool) {
    use cef::{ImplBrowser, ImplBrowserHost};

    let Some(host) = browser.host() else {
        return;
    };
    let window = host.window_handle();
    if window == 0 {
        return;
    }
    let display = cef::get_xdisplay();
    if display.is_null() {
        return;
    }
    let Ok(xlib) = x11_dl::xlib::Xlib::open() else {
        return;
    };

    host.was_hidden(i32::from(hidden));
    // SAFETY: display/window are owned by CEF on the UI thread.
    unsafe {
        if hidden {
            (xlib.XUnmapWindow)(display as *mut _, window);
        } else {
            (xlib.XMapWindow)(display as *mut _, window);
        }
    }
}
