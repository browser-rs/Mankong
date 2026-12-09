//! Small macOS window refinements for the frameless shell.

#![cfg(target_os = "macos")]

use objc2::msg_send;
use objc2::runtime::AnyObject;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Give the borderless window the usual macOS rounded content corners.
pub fn round_corners(window: &winit::window::Window) {
    let Ok(handle) = window.window_handle() else {
        return;
    };
    let ns_view = match handle.as_raw() {
        RawWindowHandle::AppKit(handle) => handle.ns_view.as_ptr(),
        _ => return,
    } as *mut AnyObject;

    // SAFETY: winit's AppKit handle is a live NSView on the main thread.
    unsafe {
        let _: () = msg_send![ns_view, setWantsLayer: true];
        let layer: *mut AnyObject = msg_send![ns_view, layer];
        if layer.is_null() {
            return;
        }
        let _: () = msg_send![layer, setCornerRadius: 10.0f64];
        let _: () = msg_send![layer, setMasksToBounds: true];
    }
}
