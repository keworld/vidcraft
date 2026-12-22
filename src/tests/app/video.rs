//! Tests for `src/app/video.rs`.
use super::*;

#[test]
fn resizing_needs_a_width_change_while_pressed() {
    assert!(is_resizing(true, Some(900.0), 850.0));
    assert!(!is_resizing(false, Some(900.0), 850.0));
    // Sub-pixel jitter is not a resize.
    assert!(!is_resizing(true, Some(900.0), 900.2));
    assert!(!is_resizing(true, None, 900.0));
}
