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

#[cfg(test)]
#[path = "../tests/ui/seek_pointer.rs"]
mod tests;
