//! Wakeup callback (C-safe) and event drain (port of customEvent/drainEvents).
//!
//! The wakeup callback runs on an arbitrary mpv thread: it must only set an
//! atomic flag (and, in the egui port, request a repaint). All mpv API calls
//! happen on the UI thread via mpv_wait_event(0) polling in `drain`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::player::mpv::{self, mpv_event};

static WAKEUP_PENDING: AtomicBool = AtomicBool::new(false);

/// egui context woken from the mpv wakeup thread. `egui::Context` is
/// Send+Sync and `request_repaint` may be called from any thread.
static REPAINT_CONTEXT: Mutex<Option<egui::Context>> = Mutex::new(None);

/// Install the context the mpv wakeup callback repaints. Called once at
/// startup; without it the UI can sleep while mpv keeps playing audio.
pub fn set_repaint_context(context: egui::Context) {
    let mut slot = REPAINT_CONTEXT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = Some(context);
}

extern "C" fn wakeup_callback(_data: *mut c_void) {
    WAKEUP_PENDING.store(true, Ordering::SeqCst);
    request_repaint();
}

/// Wake the egui UI from an mpv thread (event or render update).
pub fn request_repaint() {
    let context = REPAINT_CONTEXT
        .lock()
        .map(|slot| slot.clone())
        .unwrap_or(None);
    if let Some(context) = context {
        context.request_repaint();
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;

    #[test]
    fn wakeup_requests_a_repaint() {
        let context = egui::Context::default();
        let repaints = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&repaints);
        context.set_request_repaint_callback(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        set_repaint_context(context);
        wakeup_callback(std::ptr::null_mut());
        assert!(take_wakeup_pending());
        assert!(repaints.load(Ordering::SeqCst) >= 1);
    }
}
