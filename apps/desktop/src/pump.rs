//! CEF message-pump scheduling.
//!
//! CEF calls `on_schedule_message_pump_work(delay_ms)` whenever it wants the
//! embedder to pump its message loop. We translate that into a winit wakeup and
//! apply a small budget so a stream of `delay_ms == 0` calls cannot starve the
//! UI event loop.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Default)]
pub struct PumpState {
    /// CEF asked for a pump as soon as possible.
    pub pump_now: bool,
    /// CEF asked for a pump at (or after) this instant.
    pub next_deadline: Option<Instant>,
    /// Consecutive `delay_ms <= 0` requests; used to break busy loops.
    pub zero_delay_streak: u32,
    /// Total number of `do_message_loop_work` calls (diagnostics).
    pub total_pumps: u64,
    /// Last time CEF work was pumped.
    pub last_pump: Option<Instant>,
}

pub type Pump = Arc<Mutex<PumpState>>;

pub fn new_pump() -> Pump {
    Arc::new(Mutex::new(PumpState::default()))
}

/// Called from CEF's UI thread via `BrowserProcessHandler`.
pub fn schedule(pump: &Pump, delay_ms: i64) {
    let mut state = pump.lock().expect("pump lock poisoned");
    if delay_ms <= 0 {
        state.pump_now = true;
        state.zero_delay_streak = state.zero_delay_streak.saturating_add(1);
    } else {
        state.zero_delay_streak = 0;
        let at = Instant::now() + Duration::from_millis(delay_ms as u64);
        state.next_deadline = Some(match state.next_deadline {
            Some(previous) if previous < at => previous,
            _ => at,
        });
    }
}

/// Returns true when the caller should run one `do_message_loop_work` slice.
///
/// After a long streak of zero-delay requests, this yields for 1 ms instead of
/// spinning, giving winit a chance to process input.
pub fn should_pump(pump: &Pump) -> bool {
    let now = Instant::now();
    let mut state = pump.lock().expect("pump lock poisoned");

    let due = state.pump_now || state.next_deadline.is_some_and(|deadline| deadline <= now);
    if !due {
        return false;
    }

    if state.zero_delay_streak >= 8 {
        state.zero_delay_streak = 0;
        state.pump_now = false;
        state.next_deadline = Some(now + Duration::from_millis(1));
        return false;
    }

    state.pump_now = false;
    state.next_deadline = None;
    true
}

pub fn note_pump(pump: &Pump) {
    let mut state = pump.lock().expect("pump lock poisoned");
    state.total_pumps = state.total_pumps.saturating_add(1);
    state.last_pump = Some(Instant::now());
}

/// CEF requires periodic pumping even when it did not request work. This keeps
/// navigation/loading progressing while staying at a low idle rate.
pub fn idle_due(pump: &Pump, max_interval: Duration) -> bool {
    let state = pump.lock().expect("pump lock poisoned");
    state
        .last_pump
        .is_none_or(|last| last.elapsed() >= max_interval)
}
