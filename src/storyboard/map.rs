//! Pure time <-> storyboard slot mapping (no I/O, no UI).

/// Thumbnail size (fixed by the plan).
pub const THUMB_W: usize = 160;
pub const THUMB_H: usize = 90;
/// Planning budget for one stored JPEG frame (8 KB). Measured q5 is ~2.2 KB
/// on synthetic 1080p content; real footage compresses worse. Frames are
/// variable-size; this is only used for RAM estimates.
pub const FRAME_BUDGET_BYTES: usize = 8 * 1024;
/// Density bounds. The rate is computed from the duration, never fixed.
pub const MIN_FPS: u32 = 1;
/// Fallback upper bound when the source frame rate is unknown. When it is
/// known, the source rate itself is the ceiling: denser slots would repeat the
/// same decoded frame. (24 fps is a motion-playback threshold, not a limit for
/// static previews - what matters here is positional error, which the duration
/// model bounds by the measured cursor step.)
pub const MAX_FPS: u32 = 30;
/// Sanity bound for broken metadata (a file claiming 1000 fps).
const MAX_SOURCE_FPS: f64 = 120.0;
/// Calibration from the hover probe (`seek-full.csv`, 1785 px bar): the
/// slowest 10 % of cursor steps were 0.46 s on a 35 min video. Steps grow
/// linearly with duration (same hand speed, `Δt ∝ T/W`), so a slot no wider
/// than that step keeps the thumbnail error below what the hand can aim at.
const PROBE_DURATION_S: f64 = 35.0 * 60.0;
const PROBE_STEP_P10_S: f64 = 0.46;

/// Thumbnails per second for a media: short videos get many, long videos few,
/// so the slot is never wider than the measured slowest cursor step.
/// Clamped to [`MIN_FPS`]..[`MAX_FPS`] (10/s is past what the eye resolves).
pub fn frames_per_second(duration_ms: u64) -> u32 {
    frames_per_second_for(duration_ms, None)
}

/// Same, capped by the source frame rate when known: a slot denser than the
/// source only repeats the same decoded frame.
pub fn frames_per_second_for(duration_ms: u64, source_fps: Option<f64>) -> u32 {
    let duration_s = duration_ms.max(1) as f64 / 1000.0;
    let step = PROBE_STEP_P10_S * duration_s / PROBE_DURATION_S;
    let wanted = (1.0 / step).ceil();
    let ceiling = source_fps
        .filter(|fps| fps.is_finite() && *fps >= 1.0)
        .map(|fps| (fps.min(MAX_SOURCE_FPS).floor() as u32).max(MIN_FPS))
        .unwrap_or(MAX_FPS);
    (wanted.max(MIN_FPS as f64).min(ceiling as f64)) as u32
}

/// Slot layout of one media: bounded slot count and spacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub duration_ms: u64,
    pub slot_count: usize,
    pub interval_ms: u64,
}

impl Layout {
    /// Dynamic density: `interval = 1000 / frames_per_second(duration)`,
    /// integer milliseconds, and `slot_count = ceil(duration / interval)`.
    pub fn for_duration(duration_ms: u64) -> Self {
        Self::for_media(duration_ms, None)
    }

    /// Like [`Self::for_duration`], capped by the source frame rate.
    pub fn for_media(duration_ms: u64, source_fps: Option<f64>) -> Self {
        let duration_ms = duration_ms.max(1);
        let fps = frames_per_second_for(duration_ms, source_fps);
        let interval_ms = (1000 / fps).max(1) as u64;
        let slot_count = (duration_ms as usize)
            .div_ceil(interval_ms as usize)
            .max(1);
        Self {
            duration_ms,
            slot_count,
            interval_ms,
        }
    }

    /// Slot covering a time (clamped into the layout).
    pub fn slot_for_time(&self, time_s: f64) -> usize {
        let ms = (time_s.max(0.0) * 1000.0) as u64;
        ((ms / self.interval_ms) as usize).min(self.slot_count - 1)
    }

    /// Start time of a slot: exactly the time the generated frame belongs to,
    /// so seeking there shows the very frame the thumbnail came from.
    pub fn time_for_slot(&self, slot: usize) -> f64 {
        let slot = slot.min(self.slot_count - 1);
        let ms = ((slot as u64) * self.interval_ms).min(self.duration_ms);
        ms as f64 / 1000.0
    }
}

/// Thumbnail pixel size for a display aspect ratio: fit inside the
/// THUMB_W x THUMB_H box, preserving the aspect. No letterbox is baked in -
/// the black bars belong to the display frame, not to the stored image.
pub fn frame_size_for(display_aspect: f64) -> (usize, usize) {
    let aspect = if display_aspect.is_finite() && display_aspect > 0.0 {
        display_aspect
    } else {
        THUMB_W as f64 / THUMB_H as f64
    };
    let box_aspect = THUMB_W as f64 / THUMB_H as f64;
    if aspect >= box_aspect {
        let height = ((THUMB_W as f64 / aspect).round() as usize).clamp(1, THUMB_H);
        (THUMB_W, height)
    } else {
        let width = ((THUMB_H as f64 * aspect).round() as usize).clamp(1, THUMB_W);
        (width, THUMB_H)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_density_follows_the_duration() {
        // Calibration point: 35 min -> 3 frames/s (the probe-backed choice).
        assert_eq!(frames_per_second(35 * 60 * 1000), 3);
        let probe = Layout::for_duration(35 * 60 * 1000);
        assert_eq!(probe.interval_ms, 333);
        // Short videos are dense (capped at the source frame rate)...
        assert_eq!(frames_per_second(2 * 60 * 1000), MAX_FPS);
        let short = Layout::for_duration(2 * 60 * 1000);
        assert_eq!(short.interval_ms, 33);
        assert_eq!(short.slot_count, 3637);
        // ...long videos are sparse, down to the floor.
        assert_eq!(frames_per_second(2 * 60 * 60 * 1000), MIN_FPS);
        let movie = Layout::for_duration(2 * 60 * 60 * 1000);
        assert_eq!(movie.interval_ms, 1000);
        assert_eq!(movie.slot_count, 7200);
        // The source frame rate is the ceiling (no repeated frames).
        assert_eq!(frames_per_second_for(2 * 60 * 1000, Some(24.0)), 24);
        assert_eq!(frames_per_second_for(2 * 60 * 1000, Some(23.976)), 23);
        // A 60 fps source is honored up to what the duration model wants.
        assert_eq!(frames_per_second_for(2 * 60 * 1000, Some(60.0)), 39);
        assert_eq!(frames_per_second_for(2 * 60 * 1000, None), MAX_FPS);
        assert_eq!(frames_per_second_for(2 * 60 * 1000, Some(0.0)), MAX_FPS);
        // Broken metadata stays bounded.
        assert_eq!(
            frames_per_second_for(10_000, Some(1000.0)),
            MAX_SOURCE_FPS as u32
        );
        // Never outside the bounds.
        for minutes in [1, 5, 10, 35, 60, 120, 240] {
            let fps = frames_per_second(minutes * 60 * 1000);
            assert!((MIN_FPS..=MAX_FPS).contains(&fps), "{minutes} min -> {fps}");
        }
        // Degenerate durations still give one usable slot.
        let tiny = Layout::for_duration(0);
        assert_eq!(tiny.slot_count, 1);
        assert_eq!(tiny.interval_ms, 33);
    }

    #[test]
    fn time_and_slot_roundtrip_within_a_slot() {
        let layout = Layout::for_duration(100_000);
        for time in [0.0, 1.0, 49.9, 99.9, 100.0, 500.0] {
            let slot = layout.slot_for_time(time);
            assert!(slot < layout.slot_count);
            let representative = layout.time_for_slot(slot);
            assert_eq!(layout.slot_for_time(representative), slot);
        }
        // Clamped at both ends.
        assert_eq!(layout.slot_for_time(-5.0), 0);
        assert_eq!(layout.slot_for_time(1000.0), layout.slot_count - 1);
    }

    #[test]
    fn one_hour_fits_the_500_mb_budget() {
        let hour = Layout::for_duration(60 * 60 * 1000);
        // One hour gets 2 frames/s from the duration model.
        assert_eq!(hour.slot_count, 7200);
        let bytes = hour.slot_count * FRAME_BUDGET_BYTES;
        assert!(bytes <= 500 * 1024 * 1024, "1h = {bytes} bytes");
    }

    #[test]
    fn frame_size_keeps_the_video_aspect_without_padding() {
        assert_eq!(frame_size_for(16.0 / 9.0), (THUMB_W, THUMB_H));
        // 4:3 is limited by the height.
        assert_eq!(frame_size_for(4.0 / 3.0), (120, THUMB_H));
        // Portrait is limited by the height too, and stays narrow.
        let (width, height) = frame_size_for(9.0 / 16.0);
        assert_eq!(height, THUMB_H);
        assert!(width <= THUMB_W / 2);
        // Square and invalid inputs stay inside the box.
        assert_eq!(frame_size_for(1.0), (THUMB_H, THUMB_H));
        assert_eq!(frame_size_for(f64::NAN), (THUMB_W, THUMB_H));
        for aspect in [0.5, 1.0, 1.33, 1.78, 2.39] {
            let (w, h) = frame_size_for(aspect);
            assert!(w >= 1 && h >= 1 && w <= THUMB_W && h <= THUMB_H);
        }
    }

}
