//! Pure time <-> storyboard slot mapping (no I/O, no UI).

/// Thumbnail size (fixed by the plan).
pub const THUMB_W: usize = 160;
pub const THUMB_H: usize = 90;
/// Planning budget for one stored JPEG frame (8 KB). Measured q5 is ~2.2 KB
/// on synthetic 1080p content; real footage compresses worse. Frames are
/// variable-size; this is only used for RAM estimates.
pub const FRAME_BUDGET_BYTES: usize = 8 * 1024;
/// Thumbnails per second of video: FIXED for every media, so seek precision
/// never depends on duration. Measured with the hover probe: no cursor update
/// (fast or slow movement) ever stepped <= 0.2 s, so 5/s was never resolved;
/// the slowest deliberate movements still step ~0.6-1.4 s, so 3/s (333 ms)
/// keeps the positional error under a third of a second while cutting frames,
/// RAM and generation work by ~40 % versus 5/s.
pub const FRAMES_PER_SECOND: u32 = 3;
/// Spacing between two thumbnails, derived from the fixed rate.
pub const INTERVAL_MS: u64 = 1000 / FRAMES_PER_SECOND as u64;

/// Slot layout of one media: bounded slot count and spacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub duration_ms: u64,
    pub slot_count: usize,
    pub interval_ms: u64,
}

impl Layout {
    /// One slot every [`INTERVAL_MS`], for as long as the media lasts.
    /// No RAM budget: a 2 h movie is ~36 000 frames (~2 GB at 160x90 RGBA).
    pub fn for_duration(duration_ms: u64) -> Self {
        let duration_ms = duration_ms.max(1);
        let slot_count = (duration_ms as usize)
            .div_ceil(INTERVAL_MS as usize)
            .max(1);
        Self {
            duration_ms,
            slot_count,
            interval_ms: INTERVAL_MS,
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
    fn layout_is_a_fixed_rate_for_every_media() {
        // Fixed 3 frames per second (333 ms grid), whatever the duration.
        assert_eq!(INTERVAL_MS, 333);
        let short = Layout::for_duration(5 * 60 * 1000);
        assert_eq!(short.interval_ms, INTERVAL_MS);
        assert_eq!(short.slot_count, 901);
        let long = Layout::for_duration(10 * 60 * 1000);
        assert_eq!(long.interval_ms, INTERVAL_MS);
        assert_eq!(long.slot_count, 1802);
        // Two hours: no cap (no RAM budget).
        let movie = Layout::for_duration(2 * 60 * 60 * 1000);
        assert_eq!(movie.slot_count, 21622);
        assert_eq!(movie.interval_ms, INTERVAL_MS);
        // Degenerate durations still give one usable slot.
        let tiny = Layout::for_duration(0);
        assert_eq!(tiny.slot_count, 1);
        assert_eq!(tiny.interval_ms, INTERVAL_MS);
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
        // Fixed 3 frames/s.
        assert_eq!(hour.slot_count, 10811);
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
