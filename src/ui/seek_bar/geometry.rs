//! Pure seek geometry: fraction <-> time, pointer mapping, clamping and the
//! A-B loop marks.

use egui::Rect;

pub use crate::ui::seek_pointer::TrackGeometry;

/// Distance kept from the end so seeking to the end stops on the last frame
/// instead of ending the file (spec §5: "Tua đến cuối").
pub const END_GUARD_SECONDS: f64 = 0.05;

/// Position -> [0, 1] fraction.
pub fn fraction(position: f64, duration: f64) -> f32 {
    if !duration.is_finite() || duration <= 0.0 || !position.is_finite() {
        return 0.0;
    }
    (position / duration).clamp(0.0, 1.0) as f32
}

/// [0, 1] fraction -> seconds.
pub fn position_from_fraction(value: f32, duration: f64) -> f64 {
    if !duration.is_finite() || duration <= 0.0 {
        return 0.0;
    }
    (value.clamp(0.0, 1.0) as f64) * duration
}

/// Pointer x -> [0, 1] fraction over the track (spec 4.1).
pub fn pointer_fraction(x: f32, left: f32, width: f32) -> f32 {
    if !width.is_finite() || width <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    ((x - left) / width).clamp(0.0, 1.0)
}

/// Pointer x -> target time inside `rect`.
pub fn target_from_pointer(x: f32, rect: Rect, duration: f64) -> f64 {
    position_from_fraction(pointer_fraction(x, rect.min.x, rect.width()), duration)
}

/// Clamp a seek target so the end of the file stays the last frame instead of
/// closing the file.
pub fn clamp_seek_target(target: f64, duration: f64) -> f64 {
    if !target.is_finite() {
        return 0.0;
    }
    if !duration.is_finite() || duration <= 0.0 {
        return target.max(0.0);
    }
    target.clamp(0.0, (duration - END_GUARD_SECONDS).max(0.0))
}

/// Target after a relative step, clamped to the media and to the end guard.
pub fn step_target(base: f64, delta: f64, duration: f64) -> f64 {
    clamp_seek_target(base + delta, duration)
}

/// Target for a digit key (0 = 0 %, 9 = 90 %) or None without a duration.
pub fn percent_target(digit: u32, duration: f64) -> Option<f64> {
    if digit > 9 || !duration.is_finite() || duration <= 0.0 {
        return None;
    }
    Some(clamp_seek_target(duration * f64::from(digit) / 10.0, duration))
}

/// A-B loop marks: A is shown as soon as it is set, B once the loop is complete.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AbLoop {
    pub a: f64,
    pub b: Option<f64>,
}

/// Marker fractions of the A and (once set) B points, as fractions of duration.
pub fn ab_markers(ab: AbLoop, duration: f64) -> (Option<f32>, Option<f32>) {
    if !duration.is_finite() || duration <= 0.0 || ab.a < 0.0 || ab.a > duration {
        return (None, None);
    }
    let a = Some(fraction(ab.a, duration));
    let b = ab
        .b
        .filter(|b| *b > ab.a && *b <= duration)
        .map(|b| fraction(b, duration));
    (a, b)
}

/// A-B region as fractions (only when the loop is complete and valid).
pub fn ab_region(ab: AbLoop, duration: f64) -> Option<(f32, f32)> {
    let (a, b) = ab_markers(ab, duration);
    match (a, b) {
        (Some(a), Some(b)) if b > a => Some((a, b)),
        _ => None,
    }
}

/// What the next press of the A-B loop key does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbCycleStep {
    SetA,
    SetB,
    Clear,
}

/// `L` cycles: set A, then B, then clear.
pub fn ab_cycle_step(ab: Option<AbLoop>) -> AbCycleStep {
    match ab {
        None => AbCycleStep::SetA,
        Some(loop_marks) if loop_marks.b.is_none() => AbCycleStep::SetB,
        Some(_) => AbCycleStep::Clear,
    }
}
