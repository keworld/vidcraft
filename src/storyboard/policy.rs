//! Pure storyboard storage/lookup policy decisions.

/// Maximum distance for showing a fallback thumbnail (seconds).
pub const MAX_FALLBACK_S: f64 = 10.0;
/// Default number of dense ranges grouped into one ffmpeg child.
pub const MAX_RANGES_PER_CHILD: usize = 12;

/// Dense thumbnails are stored only for dense blocks.
pub fn should_store_dense(block_dense: bool) -> bool {
    block_dense
}

/// Keyframe JPEGs are stored only for sparse blocks (dense blocks already have dense frames).
pub fn should_store_keyframe(block_dense: bool) -> bool {
    !block_dense
}

/// A fallback image is shown only when it is within the distance cap.
pub fn fallback_allowed(distance_s: f64) -> bool {
    distance_s.is_finite() && (0.0..=MAX_FALLBACK_S).contains(&distance_s)
}

/// A contiguous dense range in slot units: `[start_slot, end_slot)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub start_slot: usize,
    pub end_slot: usize,
}

impl Range {
    pub fn len_slots(&self) -> usize {
        self.end_slot.saturating_sub(self.start_slot)
    }

    pub fn is_empty(&self) -> bool {
        self.start_slot >= self.end_slot
    }
}

/// Build contiguous missing dense ranges from a per-slot `needed && !present` mask.
pub fn missing_dense_runs(needs_dense: &[bool], present: &[bool]) -> Vec<Range> {
    let len = needs_dense.len().min(present.len());
    let mut ranges = Vec::new();
    let mut start: Option<usize> = None;
    for slot in 0..len {
        let missing = needs_dense[slot] && !present[slot];
        match (start, missing) {
            (None, true) => start = Some(slot),
            (Some(s), false) => {
                ranges.push(Range { start_slot: s, end_slot: slot });
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        ranges.push(Range { start_slot: s, end_slot: len });
    }
    ranges
}

/// Chunk contiguous ranges into batches of at most `max_ranges` ranges.
pub fn chunk_ranges(ranges: &[Range], max_ranges: usize) -> Vec<Vec<Range>> {
    if max_ranges == 0 {
        return Vec::new();
    }
    ranges.chunks(max_ranges).map(|chunk| chunk.to_vec()).collect()
}

/// Resume slot for a dense scan: first missing dense slot at/after `scanned_to_ms`.
pub fn resume_start_slot(
    needs_dense: &[bool],
    present: &[bool],
    slot_for_time_ms: impl Fn(u64) -> usize,
    scanned_to_ms: u64,
) -> Option<usize> {
    let from = slot_for_time_ms(scanned_to_ms);
    let len = needs_dense.len().min(present.len());
    (from..len)
        .find(|&slot| needs_dense[slot] && !present[slot])
        .or_else(|| (0..from.min(len)).find(|&slot| needs_dense[slot] && !present[slot]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_policy_follows_block_density() {
        assert!(should_store_dense(true));
        assert!(!should_store_dense(false));
        assert!(!should_store_keyframe(true));
        assert!(should_store_keyframe(false));
    }

    #[test]
    fn fallback_cap_boundary() {
        assert!(fallback_allowed(0.0));
        assert!(fallback_allowed(9.999));
        assert!(fallback_allowed(10.0));
        assert!(!fallback_allowed(10.001));
        assert!(!fallback_allowed(-0.1));
        assert!(!fallback_allowed(f64::NAN));
        assert!(!fallback_allowed(f64::INFINITY));
    }

    #[test]
    fn missing_runs_groups_contiguous_gaps() {
        let needs = vec![true, true, false, true, true, true, false, true];
        let present = vec![false, true, false, false, false, true, false, false];
        let runs = missing_dense_runs(&needs, &present);
        assert_eq!(
            runs,
            vec![
                Range { start_slot: 0, end_slot: 1 },
                Range { start_slot: 3, end_slot: 5 },
                Range { start_slot: 7, end_slot: 8 },
            ]
        );
    }

    #[test]
    fn chunk_ranges_splits_batches() {
        let ranges: Vec<Range> = (0..13)
            .map(|i| Range { start_slot: i * 10, end_slot: i * 10 + 5 })
            .collect();
        assert!(chunk_ranges(&ranges, 0).is_empty());
        let chunks = chunk_ranges(&ranges, 12);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 12);
        assert_eq!(chunks[1].len(), 1);
        assert_eq!(chunk_ranges(&ranges[..1], 12).len(), 1);
        assert!(chunk_ranges(&[], 12).is_empty());
    }

    #[test]
    fn resume_start_prefers_scanned_position_then_wraps() {
        let needs = vec![false, true, true, false, true];
        let present = vec![false, false, true, false, false];
        // scanned_to_ms maps to slot 3 -> slot 4 is next missing.
        let start = resume_start_slot(&needs, &present, |_| 3, 0);
        assert_eq!(start, Some(4));
        // if from end, wrap to earlier gap.
        let start = resume_start_slot(&needs, &present, |_| 5, 0);
        assert_eq!(start, Some(1));
        let none = resume_start_slot(&[true], &[true], |_| 0, 0);
        assert_eq!(none, None);
    }
}
