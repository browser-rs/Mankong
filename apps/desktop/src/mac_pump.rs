//! macOS CEF pump driven by the main CFRunLoop.
//!
//! Calling `CefDoMessageLoopWork` from inside a winit event handler can run a
//! nested AppKit run loop and trip winit's re-entrancy guard. A CFRunLoopTimer
//! runs outside the winit handler, so pumping there is safe.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use core_foundation::runloop::{
    kCFRunLoopCommonModes, CFRunLoop, CFRunLoopTimer, CFRunLoopTimerContext, CFRunLoopTimerRef,
};

use crate::pump::{self, Pump};

static PUMP: OnceLock<Pump> = OnceLock::new();

pub fn start(pump: Pump) -> CFRunLoopTimer {
    let _ = PUMP.set(pump);

    let mut context = CFRunLoopTimerContext {
        version: 0,
        info: std::ptr::null_mut(),
        retain: None,
        release: None,
        copyDescription: None,
    };

    let timer = CFRunLoopTimer::new(
        0.0,
        0.004, // 4 ms: responsive without spinning the CPU
        0,
        0,
        callback,
        &mut context,
    );

    CFRunLoop::get_main().add_timer(&timer, unsafe { kCFRunLoopCommonModes });
    timer
}

pub fn stop(timer: &CFRunLoopTimer) {
    CFRunLoop::get_main().remove_timer(timer, unsafe { kCFRunLoopCommonModes });
}

extern "C" fn callback(_timer: CFRunLoopTimerRef, _info: *mut c_void) {
    static TICKS: AtomicU64 = AtomicU64::new(0);

    let Some(pump) = PUMP.get() else {
        return;
    };

    let tick = TICKS.fetch_add(1, Ordering::Relaxed);
    if tick < 5 || tick % 1000 == 0 {
        tracing::debug!(tick, "CEF pump timer");
    }

    let start = Instant::now();
    let mut slices = 0;

    // CEF explicitly asks for work via OnScheduleMessagePumpWork, but the docs
    // also require periodic pumping even when no callback arrives. Pump one
    // slice at least every 8 ms while idle.
    let requested = pump::should_pump(pump);
    let idle = pump::idle_due(pump, Duration::from_millis(8));
    let max_slices = if requested { 4 } else { 1 };

    while slices < max_slices && start.elapsed() < Duration::from_millis(2) && (requested || idle) {
        cef::do_message_loop_work();
        pump::note_pump(pump);
        slices += 1;
        if !requested {
            break;
        }
    }
}
