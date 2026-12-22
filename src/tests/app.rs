//! Tests for `src/app`.
use super::*;

#[test]
fn the_first_frame_is_released_by_a_frame_or_the_deadline() {
    let start = Instant::now();
    let deadline = start + AUTOPLAY_WAIT;
    assert!(!autoplay_ready(false, start, deadline));
    assert!(autoplay_ready(true, start, deadline));
    assert!(autoplay_ready(false, deadline, deadline));
}

#[test]
fn the_pause_indicator_ignores_transitions_and_the_end() {
    // A deliberate pause is shown.
    assert!(shows_pause_indicator(false, false, true));
    // The held first frame of a media switch is not.
    assert!(!shows_pause_indicator(true, false, true));
    // Playing or ended: not shown.
    assert!(!shows_pause_indicator(false, false, false));
    assert!(!shows_pause_indicator(false, true, true));
}
