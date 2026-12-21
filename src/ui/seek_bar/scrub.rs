//! Scrub state machine (pointer drag or wheel) with a spring-smoothed thumb.

use std::time::{Duration, Instant};

use egui::Pos2;

use crate::ui::seek_pointer::{self, SeekCursorTracker};

use super::geometry::{fraction, position_from_fraction, step_target, TrackGeometry};

/// Time without cursor movement after which the preview is refined with one
/// exact seek (slow hand = fine frame, fast hand = keyframe fast-forward).
pub const PREVIEW_SETTLE: Duration = Duration::from_millis(80);
/// Time constant (seconds) of the thumb's spring follow. The spring starts
/// from rest (ease-in), glides and settles without overshoot, so a fast cursor
/// jump is seen sliding instead of teleporting.
pub const THUMB_SPRING_TAU: f32 = 0.07;
/// Tighter follow for discrete wheel steps (no long slide after a notch).
pub const WHEEL_SPRING_TAU: f32 = 0.02;
/// A wheel scrub ends after this idle time (like releasing a drag).
pub const WHEEL_SETTLE: Duration = Duration::from_millis(500);

/// Drag state machine (Idle/Dragging, spec 4.2). Owned by the app; the widget
/// updates it and returns throttled previews plus the exact target on release.
///
/// The thumb target is mapped ABSOLUTELY from the cursor through
/// [`crate::ui::seek_pointer`]: when the cursor stops, the thumb converges to
/// the cursor x (clamped to the track), no matter how fast it moved or whether
/// it left the window. The painted thumb eases toward that target for a few
/// frames (smooth motion from sparse pointer samples); seek commands are
/// throttled separately.
/// How a scrub started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrubSource {
    Drag,
    Wheel,
}

/// One scrub session (pointer drag or wheel). `target` is the commit value;
/// `preview` is the painted thumb time that both preview features consume.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Scrub {
    source: ScrubSource,
    origin: f64,
    /// Absolute target (what a release/settle commits).
    target: f64,
    /// Last painted preview time.
    preview: f64,
    /// Wheel only: arrival of the last notch (the session ends on idle).
    last_notch: Option<Instant>,
}

/// One frame of a scrub.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrubUpdate {
    /// Time under the painted thumb.
    pub time: f64,
    /// A wheel session went idle and must commit now.
    pub released: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SeekBarState {
    scrub: Option<Scrub>,
    pub(crate) cursor: SeekCursorTracker,
    /// Smoothed thumb fraction actually painted while scrubbing.
    shown_fraction: f32,
    /// Spring velocity of the painted thumb (fraction per second).
    shown_velocity: f32,
    last_frame: Option<Instant>,
    /// Target fraction of the last update and when it last moved, to know when
    /// the hand has settled (then the thumb snaps exactly).
    last_fraction: Option<f32>,
    last_move: Option<Instant>,
    /// Rect of the track from the last painted frame. Lets the app compute the
    /// hovered time (and its thumbnail) before this frame is drawn.
    pub(crate) track_rect: Option<egui::Rect>,
}

impl SeekBarState {
    /// Track rect painted on the previous frame, if any.
    pub fn track_rect(&self) -> Option<egui::Rect> {
        self.track_rect
    }

    /// A scrub of any source is active.
    pub fn is_scrubbing(&self) -> bool {
        self.scrub.is_some()
    }

    /// A pointer drag (not a wheel scrub) is active.
    pub fn is_dragging(&self) -> bool {
        matches!(
            self.scrub,
            Some(Scrub {
                source: ScrubSource::Drag,
                ..
            })
        )
    }

    /// Thumb position while scrubbing (overrides engine updates, spec C2).
    pub fn preview(&self) -> Option<f64> {
        self.scrub.map(|scrub| scrub.preview)
    }

    /// Smoothed thumb fraction painted this frame.
    pub fn shown(&self) -> Option<f32> {
        self.last_frame?;
        self.scrub.map(|_| self.shown_fraction)
    }

    /// Position before the scrub, for Esc cancellation.
    pub fn origin(&self) -> Option<f64> {
        self.scrub.map(|scrub| scrub.origin)
    }

    /// Start a pointer drag at `origin` (the current playback position).
    pub fn begin(&mut self, origin: f64) {
        self.scrub = Some(Scrub {
            source: ScrubSource::Drag,
            origin,
            target: origin,
            preview: origin,
            last_notch: None,
        });
        // Snap on the first frame, then glide.
        self.last_frame = None;
        self.shown_velocity = 0.0;
        self.last_fraction = None;
        self.last_move = None;
    }

    /// Feed a wheel notch. The first one starts a wheel scrub at `position`;
    /// later ones accumulate from the session target. Returns false when a
    /// pointer drag owns the bar.
    pub fn wheel_notch(
        &mut self,
        position: f64,
        duration: f64,
        delta: f64,
        now: Instant,
    ) -> bool {
        match self.scrub.as_mut() {
            Some(scrub) if scrub.source == ScrubSource::Wheel => {
                scrub.target = step_target(scrub.target, delta, duration);
                scrub.last_notch = Some(now);
                // Restart the spring from rest for every notch: no carried
                // momentum when the wheel reverses direction.
                self.shown_velocity = 0.0;
                true
            }
            Some(_) => false,
            None => {
                self.scrub = Some(Scrub {
                    source: ScrubSource::Wheel,
                    origin: position,
                    target: step_target(position, delta, duration),
                    preview: position,
                    last_notch: Some(now),
                });
                // Glide from the current position instead of snapping.
                self.shown_fraction = fraction(position, duration);
                self.shown_velocity = 0.0;
                self.last_frame = Some(now);
                self.last_fraction = None;
                self.last_move = Some(now);
                true
            }
        }
    }

    /// Critically damped spring towards the target fraction: it starts from
    /// rest (ease-in), never overshoots and snaps once close.
    fn smooth(&mut self, target: f32, now: Instant, tau: f32) -> f32 {
        let Some(last) = self.last_frame else {
            self.shown_fraction = target;
            self.shown_velocity = 0.0;
            self.last_frame = Some(now);
            return target;
        };
        let dt = now
            .saturating_duration_since(last)
            .as_secs_f32()
            .clamp(0.0, 0.1);
        self.last_frame = Some(now);
        if dt <= 0.0 {
            return self.shown_fraction;
        }
        let omega = 1.0 / tau;
        let offset = self.shown_fraction - target;
        let velocity = self.shown_velocity;
        let decay = (-omega * dt).exp();
        let next_offset = (offset + (velocity + omega * offset) * dt) * decay;
        self.shown_velocity = (velocity - omega * (velocity + omega * offset) * dt) * decay;
        self.shown_fraction = target + next_offset;
        if next_offset.abs() < 0.0005 && self.shown_velocity.abs() < 0.05 {
            self.shown_fraction = target;
            self.shown_velocity = 0.0;
        }
        self.shown_fraction
    }

    /// Tick the active scrub. A drag follows the absolute cursor; a wheel
    /// scrub follows its accumulated target and ends after [`WHEEL_SETTLE`].
    pub fn update(
        &mut self,
        pointer: Option<Pos2>,
        geometry: TrackGeometry,
        duration: f64,
        now: Instant,
    ) -> Option<ScrubUpdate> {
        let source = self.scrub?.source;
        let target_fraction = match source {
            ScrubSource::Drag => {
                let cursor = self.cursor.update(pointer)?;
                let location = seek_pointer::locate(geometry, cursor.x, duration);
                self.scrub.as_mut()?.target = location.target;
                location.fraction
            }
            ScrubSource::Wheel => {
                self.cursor.update(pointer);
                fraction(self.scrub?.target, duration)
            }
        };

        let moved = match self.last_fraction {
            // Two pixels of real movement: hand jitter must not reset a hold.
            Some(last) => (last - target_fraction).abs() * geometry.width.max(1.0) > 2.0,
            None => true,
        };
        if moved {
            self.last_fraction = Some(target_fraction);
            self.last_move = Some(now);
        }
        let tau = if source == ScrubSource::Wheel {
            WHEEL_SPRING_TAU
        } else {
            THUMB_SPRING_TAU
        };
        let shown = self.smooth(target_fraction, now, tau);

        let released = source == ScrubSource::Wheel
            && self
                .scrub
                .and_then(|scrub| scrub.last_notch)
                .is_some_and(|last| now.saturating_duration_since(last) >= WHEEL_SETTLE);
        let mut snapped = false;
        if released {
            // Hand the exact target over; the app commits it now.
            self.shown_fraction = target_fraction;
            self.shown_velocity = 0.0;
            snapped = true;
        } else if source == ScrubSource::Drag
            && self
                .last_move
                .is_some_and(|last| now.saturating_duration_since(last) >= PREVIEW_SETTLE)
        {
            // The cursor stopped: snap the painted thumb too.
            self.shown_fraction = target_fraction;
            self.shown_velocity = 0.0;
            snapped = true;
        }

        let time = position_from_fraction(
            if snapped { target_fraction } else { shown },
            duration,
        );
        let scrub = self.scrub.as_mut()?;
        scrub.preview = time;
        Some(ScrubUpdate { time, released })
    }

    /// Release: the exact target of a finished scrub.
    pub fn finish(&mut self) -> Option<f64> {
        self.last_frame = None;
        self.scrub.take().map(|scrub| scrub.target)
    }

    /// Esc: drop the scrub and return the position to restore.
    pub fn cancel(&mut self) -> Option<f64> {
        self.last_frame = None;
        self.scrub.take().map(|scrub| scrub.origin)
    }
}
