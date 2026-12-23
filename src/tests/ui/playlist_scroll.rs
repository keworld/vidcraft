//! Tests for `src/ui/playlist_panel/scroll.rs`.
use super::*;
use std::time::Duration;

fn frame(animation: &mut ScrollAnimation, now: Instant, max: f32) -> Option<f32> {
    animation.step(now, max)
}

#[test]
fn a_wheel_notch_moves_the_target_not_the_offset() {
    let now = Instant::now();
    let mut animation = ScrollAnimation::default();
    animation.wheel(-50.0, 1000.0, 100.0, now);
    // The first step has no elapsed time yet: the offset is still the real one.
    assert_eq!(frame(&mut animation, now, 1000.0), Some(100.0));
    assert!(animation.is_active());
}

#[test]
fn the_offset_glides_to_the_target_and_stops() {
    let start = Instant::now();
    let mut animation = ScrollAnimation::default();
    animation.wheel(-200.0, 1000.0, 100.0, start);
    let mut previous = 100.0;
    let mut now = start;
    let mut steps = 0;
    while animation.is_active() && steps < 100 {
        now += Duration::from_millis(16);
        if let Some(offset) = frame(&mut animation, now, 1000.0) {
            // Monotone towards the target, never overshooting it.
            assert!(offset >= previous, "{offset} < {previous}");
            assert!(offset <= 300.0 + 1e-3);
            previous = offset;
        }
        steps += 1;
    }
    assert!(!animation.is_active());
    assert!((previous - 300.0).abs() < 1e-3, "settled at {previous}");
    // Once settled nothing is applied anymore.
    assert_eq!(
        frame(&mut animation, now + Duration::from_millis(16), 1000.0),
        None
    );
}

#[test]
fn notches_accumulate_while_animating() {
    let start = Instant::now();
    let mut animation = ScrollAnimation::default();
    animation.wheel(-100.0, 1000.0, 0.0, start);
    let first = frame(&mut animation, start + Duration::from_millis(16), 1000.0);
    animation.wheel(
        -100.0,
        1000.0,
        first.unwrap(),
        start + Duration::from_millis(16),
    );
    let second = frame(&mut animation, start + Duration::from_millis(32), 1000.0);
    assert!(second.unwrap() > first.unwrap());
}

#[test]
fn the_target_is_clamped_to_the_list() {
    let now = Instant::now();
    let mut animation = ScrollAnimation::default();
    // A huge upward wheel cannot go below 0, a huge downward one not past max.
    animation.wheel(10_000.0, 500.0, 250.0, now);
    for step in 0..100u32 {
        let _ = frame(
            &mut animation,
            now + Duration::from_millis(u64::from(step) * 16),
            500.0,
        );
    }
    assert!(!animation.is_active());
    animation.wheel(-10_000.0, 500.0, 0.0, now);
    let mut step = 0u32;
    while animation.is_active() && step < 100 {
        let offset = frame(
            &mut animation,
            now + Duration::from_millis(u64::from(step) * 16),
            500.0,
        )
        .unwrap();
        assert!(offset <= 500.0 + 1e-3, "offset {offset}");
        step += 1;
    }
    assert!(!animation.is_active());
}

#[test]
fn a_shrinking_list_pulls_the_target_back() {
    let start = Instant::now();
    let mut animation = ScrollAnimation::default();
    animation.wheel(-1000.0, 1000.0, 0.0, start);
    let _ = frame(&mut animation, start + Duration::from_millis(16), 1000.0);
    // The playlist got shorter while the animation ran.
    let offset = frame(&mut animation, start + Duration::from_millis(32), 10.0).unwrap();
    assert!(offset <= 10.0 + 1e-3);
}

#[test]
fn cancel_stops_the_animation_where_it_is() {
    let start = Instant::now();
    let mut animation = ScrollAnimation::default();
    animation.wheel(-200.0, 1000.0, 0.0, start);
    let _ = frame(&mut animation, start + Duration::from_millis(16), 1000.0);
    animation.cancel();
    assert!(!animation.is_active());
    assert_eq!(
        frame(&mut animation, start + Duration::from_millis(32), 1000.0),
        None
    );
}

#[test]
fn a_stalled_ui_does_not_jump() {
    let start = Instant::now();
    let mut animation = ScrollAnimation::default();
    animation.wheel(-1000.0, 2000.0, 0.0, start);
    let _ = frame(&mut animation, start + Duration::from_millis(16), 2000.0);
    // One step after a 5 s stall follows at most MAX_STEP: it advances but
    // never teleports to the target.
    let offset = frame(&mut animation, start + Duration::from_secs(5), 2000.0).unwrap();
    assert!(offset < 1000.0, "jumped to {offset}");
    assert!(animation.is_active(), "finished in one stalled step");
}
