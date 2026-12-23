//! Animated wheel scrolling of the playlist grid.
//!
//! egui smooths a wheel notch over a few frames, but the list still jumps by
//! the whole notch at once. With smooth scrolling on, the panel owns the wheel
//! over the grid and drives the scroll offset with an exponential approach:
//! every notch glides toward its target and no frame moves more than a
//! fraction of it. Turning it off restores egui's stock behavior.

use std::time::{Duration, Instant};

/// Time constant of the approach: ~63 % of the remaining distance in this
/// time. Short enough to feel direct, long enough to hide one notch.
pub const TAU: Duration = Duration::from_millis(55);
/// Closer than this the animation snaps to its target and stops.
pub const SNAP: f32 = 0.5;
/// Longest step the animation follows (a stalled UI must not jump).
pub const MAX_STEP: Duration = Duration::from_millis(100);

/// Offset animation of the playlist grid.
#[derive(Debug, Default)]
pub struct ScrollAnimation {
    current: f32,
    target: f32,
    last: Option<Instant>,
    active: bool,
}

impl ScrollAnimation {
    /// Add one frame's wheel movement (points, positive = up like egui).
    /// `actual` is the offset the scroll area currently shows.
    pub fn wheel(&mut self, delta_y: f32, max_offset: f32, actual: f32, now: Instant) {
        if !self.active {
            self.current = actual;
            self.target = actual;
            self.last = Some(now);
        }
        self.target = (self.target - delta_y).clamp(0.0, max_offset.max(0.0));
        self.active = true;
    }

    /// One animation step; `Some(offset)` while the animation runs (the
    /// caller applies that offset this frame).
    pub fn step(&mut self, now: Instant, max_offset: f32) -> Option<f32> {
        if !self.active {
            return None;
        }
        let dt = self
            .last
            .map(|last| now.saturating_duration_since(last))
            .unwrap_or_default()
            .min(MAX_STEP);
        self.last = Some(now);
        let max_offset = max_offset.max(0.0);
        self.target = self.target.clamp(0.0, max_offset);
        // A shrinking list can leave the current offset out of range.
        self.current = self.current.clamp(0.0, max_offset);
        let factor = 1.0 - (-dt.as_secs_f32() / TAU.as_secs_f32()).exp();
        self.current += (self.target - self.current) * factor;
        if (self.target - self.current).abs() <= SNAP {
            self.current = self.target;
            self.active = false;
        }
        Some(self.current)
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Stop where it is (the user dragged the scrollbar instead).
    pub fn cancel(&mut self) {
        self.active = false;
    }
}

#[cfg(test)]
#[path = "../../tests/ui/playlist_scroll.rs"]
mod tests;
