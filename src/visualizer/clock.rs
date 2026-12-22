//! Playback clock: follows the engine's audio timestamp and interpolates it
//! between updates.
//!
//! Between two engine updates the audible time is
//! `t = audio_pts + elapsed * speed` (spec §5), extrapolated at most
//! [`MAX_EXTRAPOLATION`] so a stalled engine never drifts visibly.
//! A timestamp far from the prediction means a seek or an A-B loop.

use std::time::{Duration, Instant};

/// Never extrapolate further than this past the last engine timestamp.
pub const MAX_EXTRAPOLATION: Duration = Duration::from_millis(100);
/// A jump larger than this is a seek/loop, not clock noise.
pub const DISCONTINUITY_S: f64 = 0.5;

#[derive(Debug, Clone, Copy)]
struct Anchor {
    pts: f64,
    at: Instant,
}

/// Interpolating media clock.
#[derive(Debug, Clone)]
pub struct PlaybackClock {
    anchor: Option<Anchor>,
    speed: f64,
    paused: bool,
}

impl Default for PlaybackClock {
    fn default() -> Self {
        Self {
            anchor: None,
            speed: 1.0,
            paused: false,
        }
    }
}

impl PlaybackClock {
    /// Forget the current position (new file, seek).
    pub fn reset(&mut self) {
        self.anchor = None;
    }

    /// Follow speed/pause changes: re-anchor first so the elapsed time is
    /// converted with the speed that was actually in effect.
    pub fn set_rate(&mut self, speed: f64, paused: bool, now: Instant) {
        if let Some(time) = self.time(now) {
            self.anchor = Some(Anchor { pts: time, at: now });
        }
        self.speed = if speed.is_finite() && speed > 0.0 {
            speed
        } else {
            1.0
        };
        self.paused = paused;
    }

    /// Feed a fresh engine timestamp. Returns whether it jumps away from the
    /// extrapolated position (seek, A-B loop, track switch).
    pub fn sample(&mut self, pts: f64, now: Instant) -> bool {
        if !pts.is_finite() {
            return false;
        }
        let jump = self
            .time(now)
            .is_some_and(|predicted| (pts - predicted).abs() > DISCONTINUITY_S);
        self.anchor = Some(Anchor { pts, at: now });
        jump
    }

    /// Interpolated media time, or `None` before the first timestamp.
    pub fn time(&self, now: Instant) -> Option<f64> {
        let anchor = self.anchor?;
        if self.paused {
            return Some(anchor.pts);
        }
        let elapsed = now
            .saturating_duration_since(anchor.at)
            .min(MAX_EXTRAPOLATION)
            .as_secs_f64();
        Some(anchor.pts + elapsed * self.speed)
    }
}

#[cfg(test)]
#[path = "../tests/visualizer/clock.rs"]
mod tests;
