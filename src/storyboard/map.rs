//! Pure time <-> storyboard slot mapping (no I/O, no UI).

/// Thumbnail size (fixed by the plan).
pub const THUMB_W: usize = 160;
pub const THUMB_H: usize = 90;
/// Raw RGBA size of one thumbnail.
pub const FRAME_BYTES: usize = THUMB_W * THUMB_H * 4;
/// Maximum slots kept in RAM (1200 * 160 * 90 * 4 = ~69 MB worst case).
pub const MAX_SLOTS: usize = 1200;
/// Minimum spacing between two thumbnails (finer seek granularity).
pub const MIN_INTERVAL_MS: u64 = 500;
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
    /// At most `MAX_SLOTS` slots, at least `MIN_INTERVAL_MS` apart.
    pub fn for_duration(duration_ms: u64) -> Self {
        let duration_ms = duration_ms.max(1);
        let interval_ms = ((duration_ms as usize).div_ceil(MAX_SLOTS))
            .max(MIN_INTERVAL_MS as usize) as u64;
        let slot_count = ((duration_ms as usize).div_ceil(interval_ms as usize))
            .clamp(1, MAX_SLOTS);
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

    /// Representative (middle) time of a slot, clamped to the duration.
    pub fn time_for_slot(&self, slot: usize) -> f64 {
        let slot = slot.min(self.slot_count - 1);
        let ms = ((slot as u64) * self.interval_ms + self.interval_ms / 2).min(self.duration_ms);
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
    fn layout_is_bounded_and_spaced() {
        // Short media: minimum spacing, slots from the duration.
        let short = Layout::for_duration(5 * 60 * 1000);
        assert_eq!(short.interval_ms, MIN_INTERVAL_MS);
        assert_eq!(short.slot_count, 600);
        // Ten minutes already fills every slot at half a second.
        let long = Layout::for_duration(10 * 60 * 1000);
        assert_eq!(long.slot_count, MAX_SLOTS);
        assert_eq!(long.interval_ms, 500);
        // Two hours: capped at MAX_SLOTS.
        let movie = Layout::for_duration(2 * 60 * 60 * 1000);
        assert_eq!(movie.slot_count, MAX_SLOTS);
        assert_eq!(movie.interval_ms, 6_000);
        // Degenerate durations still give one usable slot.
        let tiny = Layout::for_duration(0);
        assert_eq!(tiny.slot_count, 1);
        assert_eq!(tiny.interval_ms, MIN_INTERVAL_MS);
        // Memory bound (checked at compile time): < 70 MB worst case.
        const { assert!(MAX_SLOTS * FRAME_BYTES <= 70 * 1024 * 1024) };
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
        let order = bisection_order(MAX_SLOTS);
        let first: Vec<usize> = order[..16].to_vec();
        let spread = first.iter().max().unwrap() - first.iter().min().unwrap();
        assert!(spread >= MAX_SLOTS / 2, "spread = {spread}");
    }
}
