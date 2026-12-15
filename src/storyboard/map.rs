//! Pure time <-> storyboard slot mapping (no I/O, no UI).

/// Thumbnail size (fixed by the plan).
pub const THUMB_W: usize = 160;
pub const THUMB_H: usize = 90;
/// Raw RGBA size of one thumbnail.
pub const FRAME_BYTES: usize = THUMB_W * THUMB_H * 4;
/// Thumbnails per second of video: FIXED for every media, so seek precision
/// never depends on duration. 5/s (one every 200 ms) is the comfort point:
/// consecutive images stay clearly related while scrubbing, and 10/s merely
/// doubles memory and generation cost for little perceptual gain.
pub const FRAMES_PER_SECOND: u32 = 5;
/// Spacing between two thumbnails, derived from the fixed rate.
pub const INTERVAL_MS: u64 = 1000 / FRAMES_PER_SECOND as u64;
/// Representative slots of the fast coarse pass.
pub const COARSE_POINTS: usize = 100;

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

/// Bisection priority order over `count` slots: middle first, then the
/// quarters, eighths, ... so the whole timeline is covered as early as
/// possible. Every index appears exactly once.
pub fn bisection_order(count: usize) -> Vec<usize> {
    let mut order = Vec::with_capacity(count);
    if count == 0 {
        return order;
    }
    let mut seen = vec![false; count];
    let mut segments = 1usize;
    while order.len() < count {
        for segment in 0..segments {
            let fraction = (segment as f64 + 0.5) / segments as f64;
            let index = ((fraction * count as f64) as usize).min(count - 1);
            if !seen[index] {
                seen[index] = true;
                order.push(index);
            }
        }
        segments = segments.saturating_mul(2);
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_a_fixed_rate_for_every_media() {
        // Fixed 5 frames per second, whatever the duration.
        let short = Layout::for_duration(5 * 60 * 1000);
        assert_eq!(short.interval_ms, INTERVAL_MS);
        assert_eq!(short.slot_count, 5 * 60 * 5);
        let long = Layout::for_duration(10 * 60 * 1000);
        assert_eq!(long.interval_ms, INTERVAL_MS);
        assert_eq!(long.slot_count, 10 * 60 * 5);
        // Two hours: no cap, ~2 GB of frames by policy (no RAM budget).
        let movie = Layout::for_duration(2 * 60 * 60 * 1000);
        assert_eq!(movie.slot_count, 2 * 60 * 60 * 5);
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

    #[test]
    fn bisection_covers_everything_middle_first() {
        assert_eq!(bisection_order(0), Vec::<usize>::new());
        assert_eq!(bisection_order(1), vec![0]);
        let order = bisection_order(8);
        assert_eq!(order.len(), 8);
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..8).collect::<Vec<_>>());
        // The middle is first, then the quarter points.
        assert_eq!(&order[..3], &[4, 2, 6]);
        // A large layout is covered early: the first 16 points span the video.
        let slots = Layout::for_duration(2 * 60 * 60 * 1000).slot_count;
        let order = bisection_order(slots);
        let first: Vec<usize> = order[..16].to_vec();
        let spread = first.iter().max().unwrap() - first.iter().min().unwrap();
        assert!(spread >= slots / 2, "spread = {spread}");
    }
}
