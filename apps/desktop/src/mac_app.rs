//! Minimal macOS AppKit compatibility shims for CEF.
//!
//! CEF's Alloy runtime requires the `CefAppProtocol` selectors
//! `isHandlingSendEvent` / `setHandlingSendEvent:` and wraps `NSApplication`'s
//! `sendEvent:`. Winit owns the NSApplication instance and does not implement
//! them, so CEF raises `NSInvalidArgumentException` as soon as Alloy style is
//! enabled.
//!
//! We install the same behavior as CEF's `SimpleApplication` on the existing
//! `NSApplication` class, before winit creates the shared application:
//! - add the two protocol methods;
//! - swizzle `sendEvent:` to maintain the flag around the original call.
//!
//! CEF itself is pumped from a CFRunLoop timer outside winit's event handler,
//! so nested pumping is avoided independently of this flag.

use objc2::ffi::{class_addMethod, class_getInstanceMethod, method_setImplementation};
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::sel;

static mut HANDLING_SEND_EVENT: bool = false;
static mut ORIGINAL_SEND_EVENT: Option<Imp> = None;

unsafe extern "C-unwind" fn is_handling_send_event(_this: *mut AnyObject, _cmd: Sel) -> i8 {
    // SAFETY: single-threaded AppKit access on the main thread.
    unsafe { i8::from(HANDLING_SEND_EVENT) }
}

unsafe extern "C-unwind" fn set_handling_send_event(_this: *mut AnyObject, _cmd: Sel, value: i8) {
    // SAFETY: single-threaded AppKit access on the main thread.
    unsafe {
        HANDLING_SEND_EVENT = value != 0;
    }
}

unsafe extern "C-unwind" fn send_event(this: *mut AnyObject, cmd: Sel, event: *mut AnyObject) {
    // SAFETY: mirrors CEF's SimpleApplication::sendEvent: wrapping the original
    // implementation with the CefAppProtocol flag.
    unsafe {
        let previous = HANDLING_SEND_EVENT;
        HANDLING_SEND_EVENT = true;

        if let Some(original) = ORIGINAL_SEND_EVENT {
            let original: unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) =
                std::mem::transmute(original);
            original(this, cmd, event);
        }

        HANDLING_SEND_EVENT = previous;
    }
}

/// Install the CEF-required methods on `NSApplication`.
///
/// Must run before the winit event loop creates the shared application.
pub fn install() {
    unsafe {
        let Some(cls) = AnyClass::get(c"NSApplication") else {
            tracing::warn!("NSApplication class not found; CEF Alloy may crash");
            return;
        };
        let cls = cls as *const AnyClass as *mut AnyClass;

        let is_types = c"c@:";
        let set_types = c"v@:c";

        let added_is = class_addMethod(
            cls,
            sel!(isHandlingSendEvent),
            std::mem::transmute::<*const (), Imp>(is_handling_send_event as *const ()),
            is_types.as_ptr(),
        );
        let added_set = class_addMethod(
            cls,
            sel!(setHandlingSendEvent:),
            std::mem::transmute::<*const (), Imp>(set_handling_send_event as *const ()),
            set_types.as_ptr(),
        );

        if !added_is.as_bool() || !added_set.as_bool() {
            tracing::warn!(
                added_is = added_is.as_bool(),
                added_set = added_set.as_bool(),
                "could not add CEF send-event methods to NSApplication"
            );
        }

        let method = class_getInstanceMethod(cls, sel!(sendEvent:));
        if method.is_null() {
            tracing::warn!("NSApplication sendEvent: not found; CEF Alloy may crash");
            return;
        }

        let original = method_setImplementation(
            method,
            std::mem::transmute::<*const (), Imp>(send_event as *const ()),
        );
        ORIGINAL_SEND_EVENT = original;
    }
}
