//! Pure time <-> storyboard slot mapping (no I/O, no UI).

/// Thumbnail size (fixed by the plan).
pub const THUMB_W: usize = 160;
pub const THUMB_H: usize = 90;
/// Raw RGBA size of one thumbnail.
pub const FRAME_BYTES: usize = THUMB_W * THUMB_H * 4;
/// Maximum slots kept in RAM (600 * 160 * 90 * 4 = ~35 MB).
pub const MAX_SLOTS: usize = 600;
/// Minimum spacing between two thumbnails.
pub const MIN_INTERVAL_MS: u64 = 2000;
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
        // Short media: minimum spacing, fewer slots.
        let short = Layout::for_duration(10 * 60 * 1000);
        assert_eq!(short.interval_ms, MIN_INTERVAL_MS);
        assert_eq!(short.slot_count, 300);
        // Two hours: capped at MAX_SLOTS.
        let movie = Layout::for_duration(2 * 60 * 60 * 1000);
        assert_eq!(movie.slot_count, MAX_SLOTS);
        assert_eq!(movie.interval_ms, 12_000);
        // Degenerate durations still give one usable slot.
        let tiny = Layout::for_duration(0);
        assert_eq!(tiny.slot_count, 1);
        assert_eq!(tiny.interval_ms, MIN_INTERVAL_MS);
        // Memory bound (checked at compile time).
        const { assert!(MAX_SLOTS * FRAME_BYTES <= 35 * 1024 * 1024) };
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
