//! Wakeup callback (C-safe) and event drain (port of customEvent/drainEvents).
//!
//! The wakeup callback runs on an arbitrary mpv thread: it must only set an
//! atomic flag (and, in the egui port, request a repaint). All mpv API calls
//! happen on the UI thread via mpv_wait_event(0) polling in `drain`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::player::mpv::{self, mpv_event};

static WAKEUP_PENDING: AtomicBool = AtomicBool::new(false);

extern "C" fn wakeup_callback(_data: *mut c_void) {
    WAKEUP_PENDING.store(true, Ordering::SeqCst);
}

/// Register the C-safe wakeup callback on an mpv handle.
pub fn set_wakeup_callback(handle: *mut c_void) {
    mpv::set_wakeup_callback(handle, Some(wakeup_callback));
}

/// Whether a wakeup has been requested since the last check.
pub fn wakeup_pending() -> bool {
    WAKEUP_PENDING.load(Ordering::SeqCst)
}

/// Clear the wakeup flag (call before draining, as the Qt port does).
pub fn take_wakeup_pending() -> bool {
    WAKEUP_PENDING.swap(false, Ordering::SeqCst)
}

/// Drain pending mpv events: loop mpv_wait_event(0) until it reports
/// MPV_EVENT_NONE. `on_event` is called for each event, in order.
pub fn drain(handle: *mut c_void, mut on_event: impl FnMut(mpv_event)) {
    loop {
        match mpv::wait_event(handle, 0.0) {
            None => break,
            Some(ev) => on_event(ev),
        }
    }
}
