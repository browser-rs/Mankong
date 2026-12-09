//! macOS frameless-window drag support.
//!
//! The chrome UI declares draggable regions with `-webkit-app-region: drag`.
//! CEF reports them through `DragHandler::on_draggable_regions_changed`; this
//! module remembers them and turns a mouse-down inside one into a native
//! window drag.

#![cfg(target_os = "macos")]

use std::mem::forget;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::Mutex;

use block2::RcBlock;
use objc2::msg_send;
use objc2::runtime::AnyObject;
use objc2_foundation::NSPoint;

use crate::cef_client::DragRect;

static REGIONS: Mutex<Vec<DragRect>> = Mutex::new(Vec::new());
static NS_WINDOW: AtomicPtr<AnyObject> = AtomicPtr::new(ptr::null_mut());
static INSTALLED: AtomicBool = AtomicBool::new(false);

pub fn set_regions(regions: Vec<DragRect>) {
    *REGIONS.lock().expect("drag regions poisoned") = regions;
}

fn contains(region: &DragRect, point: NSPoint) -> bool {
    point.x >= region.x
        && point.x < region.x + region.width
        && point.y >= region.y
        && point.y < region.y + region.height
}

fn is_draggable(regions: &[DragRect], x: f64, y: f64) -> bool {
    let point = NSPoint::new(x, y);
    let hit = regions
        .iter()
        .any(|region| region.draggable && contains(region, point));
    let blocked = regions
        .iter()
        .any(|region| !region.draggable && contains(region, point));
    hit && !blocked
}

/// Install a local mouse-down monitor for the chrome draggable regions.
///
/// `performWindowDragWithEvent` enters AppKit's native drag loop, so the
/// window follows the mouse without a WebSocket round-trip.
pub fn install(window: &winit::window::Window) {
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let ns_view = match window.window_handle().expect("window handle").as_raw() {
        RawWindowHandle::AppKit(handle) => handle.ns_view.as_ptr(),
        _ => return,
    } as *mut AnyObject;

    // SAFETY: winit's AppKit handle is a live NSView on the main thread.
    let ns_window: *mut AnyObject = unsafe { msg_send![ns_view, window] };
    if ns_window.is_null() {
        tracing::warn!("drag monitor: no NSWindow");
        return;
    }
    NS_WINDOW.store(ns_window, Ordering::SeqCst);

    let handler = RcBlock::new(|event: *mut AnyObject| -> *mut AnyObject {
        // SAFETY: AppKit passes a live NSEvent; all selectors are main-thread.
        unsafe {
            let window: *mut AnyObject = msg_send![event, window];
            if window.is_null() || window != NS_WINDOW.load(Ordering::SeqCst) {
                return event;
            }

            let point: NSPoint = msg_send![event, locationInWindow];
            let content: *mut AnyObject = msg_send![window, contentView];
            if content.is_null() {
                return event;
            }
            // Winit's content view is flipped, so this yields top-left DIPs
            // matching the chrome browser's view coordinates.
            let nil: *mut AnyObject = ptr::null_mut();
            let point: NSPoint = msg_send![content, convertPoint: point, fromView: nil];

            let inside = REGIONS
                .lock()
                .map(|regions| is_draggable(&regions, point.x, point.y))
                .unwrap_or(false);

            if inside {
                let _: () = msg_send![window, performWindowDragWithEvent: event];
                return ptr::null_mut();
            }

            event
        }
    });

    // NSEventMaskLeftMouseDown = 1 << 0.
    let monitor: *mut AnyObject = unsafe {
        msg_send![
            objc2::class!(NSEvent),
            addLocalMonitorForEventsMatchingMask: 1u64,
            handler: &*handler
        ]
    };
    if monitor.is_null() {
        tracing::warn!("failed to install macOS drag monitor");
    }

    // AppKit copies the handler block; keep the Rust wrapper alive as well.
    forget(handler);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64, draggable: bool) -> DragRect {
        DragRect {
            x,
            y,
            width,
            height,
            draggable,
        }
    }

    #[test]
    fn non_draggable_holes_win() {
        let regions = vec![
            rect(0.0, 0.0, 1000.0, 30.0, true),
            rect(10.0, 4.0, 120.0, 26.0, false),
        ];

        assert!(is_draggable(&regions, 500.0, 15.0));
        assert!(!is_draggable(&regions, 20.0, 15.0));
        assert!(!is_draggable(&regions, 500.0, 40.0));
    }
}
