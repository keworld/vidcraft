//! Tests for `src/player/event_loop`.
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
