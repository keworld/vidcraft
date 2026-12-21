//! Tests for `src/ui/seek_pointer`.
use super::*;

fn geometry() -> TrackGeometry {
    TrackGeometry {
        left: 100.0,
        width: 800.0,
    }
}

#[test]
fn thumb_x_equals_cursor_x_inside_the_track() {
    for x in [100.0, 250.5, 500.0, 899.0] {
        let location = locate(geometry(), x, 200.0);
        assert!(
            (location.thumb_x - x).abs() < 1e-4,
            "cursor {x} vs thumb {}",
            location.thumb_x
        );
    }
}

#[test]
fn cursor_outside_clamps_to_the_ends() {
    let outside_left = locate(geometry(), -500.0, 200.0);
    assert_eq!(outside_left.fraction, 0.0);
    assert_eq!(outside_left.thumb_x, 100.0);
    assert_eq!(outside_left.target, 0.0);
    let outside_right = locate(geometry(), 5000.0, 200.0);
    assert_eq!(outside_right.fraction, 1.0);
    assert_eq!(outside_right.thumb_x, 900.0);
    assert_eq!(outside_right.target, 200.0);
}

#[test]
fn midpoint_is_half_of_the_duration() {
    let location = locate(geometry(), 500.0, 120.0);
    assert_eq!(location.fraction, 0.5);
    assert_eq!(location.target, 60.0);
}

#[test]
fn tracker_keeps_the_last_cursor_when_the_pointer_disappears() {
    let mut tracker = SeekCursorTracker::default();
    assert_eq!(tracker.update(None), None);
    assert_eq!(
        tracker.update(Some(Pos2::new(42.0, 7.0))).map(|c| c.x),
        Some(42.0)
    );
    // Pointer outside the window: the thumb keeps the last position.
    assert_eq!(tracker.update(None).map(|c| c.x), Some(42.0));
    assert_eq!(
        tracker.update(Some(Pos2::new(60.0, 7.0))).map(|c| c.x),
        Some(60.0)
    );
    tracker.reset();
    assert_eq!(tracker.update(None), None);
}

#[test]
fn target_never_exceeds_the_media_bounds() {
    assert_eq!(time_at(geometry(), 900.0, 100.0), 100.0);
    assert_eq!(time_at(geometry(), 100.0, 100.0), 0.0);
    assert_eq!(time_at(geometry(), 500.0, 0.0), 0.0);
    assert_eq!(time_at(geometry(), 500.0, f64::NAN), 0.0);
}

#[test]
fn moving_fast_or_slow_ends_at_the_same_absolute_x() {
    // The mapping is absolute: many small steps and one big step to the
    // same final cursor give exactly the same location.
    let mut slow = SeekCursorTracker::default();
    let mut fast = SeekCursorTracker::default();
    for x in (300..=700).step_by(10) {
        slow.update(Some(Pos2::new(x as f32, 0.0)));
    }
    fast.update(Some(Pos2::new(700.0, 0.0)));
    let a = locate(geometry(), slow.last().unwrap().x, 100.0);
    let b = locate(geometry(), fast.last().unwrap().x, 100.0);
    assert_eq!(a, b);
}

impl SeekCursorTracker {
    pub(crate) fn last(&self) -> Option<SeekCursor> {
        self.last
    }

    fn reset(&mut self) {
        self.last = None;
    }
}

/// Target time of a cursor x, clamped to the media.
fn time_at(geometry: TrackGeometry, cursor_x: f32, duration: f64) -> f64 {
    locate(geometry, cursor_x, duration).target
}
