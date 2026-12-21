//! Throttled seek queue: at most one seek in flight, the newest target wins.

use std::time::{Duration, Instant};

use super::geometry::step_target;

/// Drag command throttle (~250 ms in the source).
pub fn should_emit(last: Option<Instant>, now: Instant, throttle: Duration) -> bool {
    match last {
        None => true,
        Some(last) => now.duration_since(last) >= throttle,
    }
}

/// Kind of seek a target needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeekKind {
    /// Fast keyframe seek (scrub preview while no storyboard is available).
    Fast,
    /// Exact seek (commits).
    Exact,
}

/// One in-flight seek plus the latest target; intermediate targets are
/// dropped so the engine queue cannot fill up (spec 4.3).
#[derive(Debug, Clone, Default)]
pub struct SeekQueue {
    pending: Option<(f64, SeekKind)>,
    /// Target sent and when: the next one waits for the engine to settle.
    in_flight: Option<((f64, SeekKind), Instant)>,
    last_emit: Option<Instant>,
}

/// A no-op seek may emit no playback-restart event: never wait longer.
const SEEK_SETTLE_FALLBACK: Duration = Duration::from_millis(250);

impl SeekQueue {
    /// Queue a seek of the given kind.
    pub fn request(&mut self, target: f64, kind: SeekKind) {
        self.pending = Some((target, kind));
    }

    /// Accumulate a relative step from the newest target (pending or running),
    /// falling back to `position`. Returns the new target. Repeated presses
    /// therefore add up even while a seek is still running.
    pub fn request_step(&mut self, position: f64, delta: f64, duration: f64) -> f64 {
        let base = self.target().unwrap_or(position);
        let target = step_target(base, delta, duration);
        self.request(target, SeekKind::Exact);
        target
    }

    /// Newest known target: pending, else the one already running, else None.
    /// Repeated key presses accumulate from this, not from the display.
    pub fn target(&self) -> Option<f64> {
        self.pending
            .map(|(target, _)| target)
            .or(self.in_flight.map(|((target, _), _)| target))
    }

    pub fn cancel(&mut self) {
        self.pending = None;
        self.in_flight = None;
    }

    /// The next seek to send: at most one in flight. `seeking` is mpv's state
    /// (true until the new frame is ready); the fallback covers seeks that
    /// emit no restart event.
    pub fn poll(
        &mut self,
        seeking: bool,
        now: Instant,
        throttle: Duration,
    ) -> Option<(f64, SeekKind)> {
        if let Some(((_, _), sent)) = self.in_flight {
            if seeking && now.duration_since(sent) < SEEK_SETTLE_FALLBACK {
                return None;
            }
            self.in_flight = None;
        }
        let (target, kind) = self.pending?;
        if should_emit(self.last_emit, now, throttle) {
            self.pending = None;
            self.last_emit = Some(now);
            self.in_flight = Some(((target, kind), now));
            Some((target, kind))
        } else {
            None
        }
    }
}
