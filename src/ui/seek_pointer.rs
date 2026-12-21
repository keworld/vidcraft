//! Absolute cursor -> seek-track mapping during a cursor seek.
//!
//! The pointer may be anywhere: inside the track, beyond its ends, or outside
//! the program window. This module is the single place that turns that cursor
//! position into a clamped track fraction, the thumb x and the target time,
//! so the drag state, the thumb and the tooltip never do their own arithmetic.

use egui::{Pos2, Rect};

/// Horizontal geometry of a seek track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackGeometry {
    pub left: f32,
    pub width: f32,
}

impl TrackGeometry {
    pub fn from_rect(rect: Rect) -> Self {
        Self {
            left: rect.left(),
            width: rect.width().max(0.0),
        }
    }

    /// Clamped [0, 1] fraction for an absolute cursor x: outside the track
    /// (including outside the window) it sticks to the nearest end.
    pub fn fraction_at(&self, cursor_x: f32) -> f32 {
        if self.width <= 0.0 || !cursor_x.is_finite() {
            return 0.0;
        }
        ((cursor_x - self.left) / self.width).clamp(0.0, 1.0)
    }

    /// Absolute thumb x for a fraction.
    pub fn x_at(&self, fraction: f32) -> f32 {
        self.left + self.width * fraction.clamp(0.0, 1.0)
    }
}

/// One cursor position in window coordinates (possibly outside the window).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeekCursor {
    pub x: f32,
    pub y: f32,
}

impl SeekCursor {
    pub fn new(position: Pos2) -> Self {
        Self {
            x: position.x,
            y: position.y,
        }
    }
}

/// Keeps the last known cursor while the pointer temporarily disappears
/// (the cursor left the window during a drag): the thumb must not jump.
#[derive(Debug, Clone, Default)]
pub struct SeekCursorTracker {
    last: Option<SeekCursor>,
}

impl SeekCursorTracker {
    pub fn update(&mut self, pointer: Option<Pos2>) -> Option<SeekCursor> {
        if let Some(position) = pointer {
            self.last = Some(SeekCursor::new(position));
        }
        self.last
    }

    #[cfg(test)]
    pub fn last(&self) -> Option<SeekCursor> {
        self.last
    }

    #[cfg(test)]
    pub fn reset(&mut self) {
        self.last = None;
    }
}

/// All horizontal values derived from one cursor position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeekLocation {
    pub fraction: f32,
    pub thumb_x: f32,
    pub target: f64,
}

/// Map a cursor x onto the track: the thumb x equals the cursor x whenever the
/// cursor is inside the track, and sits on the nearest end when it is not.
pub fn locate(geometry: TrackGeometry, cursor_x: f32, duration: f64) -> SeekLocation {
    let fraction = geometry.fraction_at(cursor_x);
    let target = if duration.is_finite() && duration > 0.0 {
        f64::from(fraction) * duration
    } else {
        0.0
    };
    SeekLocation {
        fraction,
        thumb_x: geometry.x_at(fraction),
        target,
    }
}

/// Target time of a cursor x, clamped to the media.
#[cfg(test)]
pub fn time_at(geometry: TrackGeometry, cursor_x: f32, duration: f64) -> f64 {
    locate(geometry, cursor_x, duration).target
}

#[cfg(test)]
mod tests {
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
}
