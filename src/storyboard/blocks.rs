//! Pure block map built from keyframe PTS (milliseconds).
//!
//! A block starts at a keyframe boundary and closes at the first keyframe
//! that is >= `target_ms` away from the block start. The final block ends at
//! EOF (represented by `duration_ms`); only the last block may be shorter
//! than the target in that special case.

/// Target block length used by the GOP-aligned grouping policy.
pub const TARGET_BLOCK_MS: u64 = 10_000;

/// A contiguous time range with a dense/sparse storage class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    pub index: usize,
    pub start_ms: u64,
    /// Exclusive end in milliseconds (EOF for the last block).
    pub end_ms: u64,
    /// Dense blocks store per-slot thumbnails; sparse blocks store keyframes.
    pub dense: bool,
}

impl Block {
    pub fn contains_ms(&self, time_ms: u64) -> bool {
        time_ms >= self.start_ms && time_ms < self.end_ms
    }

    pub fn len_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }

    pub fn is_empty(&self) -> bool {
        self.start_ms >= self.end_ms
    }
}

/// Block map derived from keyframe PTS values.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BlockMap {
    blocks: Vec<Block>,
}

impl BlockMap {
    /// Build blocks from sorted keyframe PTS values in milliseconds.
    ///
    /// - Boundaries are keyframes only (never mid-GOP), except the final end
    ///   which is `duration_ms` (EOF).
    /// - A block closes at the first keyframe whose distance from the block
    ///   start is >= 10 s.
    /// - Block 0 is dense; parity alternates (`dense = index % 2 == 0`).
    /// - Empty input yields no blocks.
    pub fn from_keyframes(keyframes_ms: &[u64], duration_ms: u64) -> Self {
        Self::from_keyframes_inner(keyframes_ms, duration_ms, true)
    }

    /// Build blocks progressively. When `complete` is false, the trailing
    /// (possibly still-open) block is omitted so it is never persisted as done.
    pub fn from_keyframes_progressive(keyframes_ms: &[u64], duration_ms: u64, complete: bool) -> Self {
        Self::from_keyframes_inner(keyframes_ms, duration_ms, complete)
    }

    fn from_keyframes_inner(keyframes_ms: &[u64], duration_ms: u64, complete: bool) -> Self {
        if keyframes_ms.is_empty() {
            return Self { blocks: Vec::new() };
        }
        let mut sorted: Vec<u64> = keyframes_ms
            .iter()
            .copied()
            .filter(|&pts| pts <= duration_ms)
            .collect();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.is_empty() {
            return Self { blocks: Vec::new() };
        }
        // Ensure the first block starts at the first keyframe.
        let mut blocks = Vec::new();
        let mut start_idx = 0usize;
        let mut start_ms = sorted[0];
        while start_idx < sorted.len() {
            // Find first keyframe that closes this block.
            let mut end_idx = None;
            for (idx, &pts) in sorted.iter().enumerate().skip(start_idx + 1) {
                if pts.saturating_sub(start_ms) >= TARGET_BLOCK_MS {
                    end_idx = Some(idx);
                    break;
                }
            }
            let index = blocks.len();
            let dense = index % 2 == 0;
            if let Some(end_idx) = end_idx {
                let end_ms = sorted[end_idx];
                if end_ms > start_ms {
                    blocks.push(Block {
                        index,
                        start_ms,
                        end_ms,
                        dense,
                    });
                }
                start_idx = end_idx;
                start_ms = end_ms;
            } else {
                // Last block: ends at EOF only when scan is complete.
                if complete {
                    let end_ms = duration_ms.max(start_ms);
                    if end_ms > start_ms {
                        blocks.push(Block {
                            index,
                            start_ms,
                            end_ms,
                            dense,
                        });
                    }
                }
                break;
            }
        }
        Self { blocks }
    }

    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    pub fn block_for_time(&self, time_ms: u64) -> Option<&Block> {
        self.blocks
            .iter()
            .find(|block| block.contains_ms(time_ms))
            .or_else(|| self.blocks.last().filter(|block| time_ms == block.end_ms))
    }

    pub fn block_for_index(&self, index: usize) -> Option<&Block> {
        self.blocks.get(index)
    }
}

/// Nearest keyframe PTS to `time_ms`.
///
/// Tie-break: prefer the earlier keyframe (stable, deterministic).
pub fn nearest_keyframe(keyframes_ms: &[u64], time_ms: u64) -> Option<u64> {
    if keyframes_ms.is_empty() {
        return None;
    }
    let mut best: Option<u64> = None;
    let mut best_dist: u64 = u64::MAX;
    for &pts in keyframes_ms {
        let dist = pts.abs_diff(time_ms);
        if dist < best_dist || (dist == best_dist && best.is_some_and(|b| pts < b)) {
            best = Some(pts);
            best_dist = dist;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(seconds: u64) -> u64 {
        seconds * 1000
    }

    fn keyframes_every(step_s: u64, count: usize) -> Vec<u64> {
        (0..count).map(|i| i as u64 * step_s * 1000).collect()
    }

    #[test]
    fn gop_3s_groups_to_12s_blocks() {
        let kfs = keyframes_every(3, 21); // 0..60s
        let map = BlockMap::from_keyframes(&kfs, ms(60));
        let lens: Vec<u64> = map.blocks().iter().map(|b| b.len_ms() / 1000).collect();
        assert_eq!(lens, vec![12, 12, 12, 12, 12]);
        assert!(map.blocks()[0].dense);
        assert!(!map.blocks()[1].dense);
        assert!(map.blocks()[2].dense);
    }

    #[test]
    fn gop_5s_groups_to_10s_blocks() {
        let kfs = keyframes_every(5, 13); // 0..60
        let map = BlockMap::from_keyframes(&kfs, ms(60));
        let lens: Vec<u64> = map.blocks().iter().map(|b| b.len_ms() / 1000).collect();
        assert_eq!(lens, vec![10, 10, 10, 10, 10, 10]);
        assert_eq!(map.blocks()[0].start_ms, 0);
        assert_eq!(map.blocks().last().unwrap().end_ms, ms(60));
    }

    #[test]
    fn gop_15s_makes_15s_blocks() {
        let kfs = keyframes_every(15, 5); // 0,15,30,45,60
        let map = BlockMap::from_keyframes(&kfs, ms(60));
        let lens: Vec<u64> = map.blocks().iter().map(|b| b.len_ms() / 1000).collect();
        assert_eq!(lens, vec![15, 15, 15, 15]);
        assert!(map.blocks()[0].dense);
        assert!(!map.blocks()[1].dense);
    }

    #[test]
    fn gop_30s_makes_30s_blocks() {
        let kfs = keyframes_every(30, 5); // 0,30,60,90,120
        let map = BlockMap::from_keyframes(&kfs, ms(120));
        let lens: Vec<u64> = map.blocks().iter().map(|b| b.len_ms() / 1000).collect();
        assert_eq!(lens, vec![30, 30, 30, 30]);
    }

    #[test]
    fn variable_gop_uses_keyframe_boundaries_only() {
        let kfs = vec![0, 2_000, 9_000, 11_000, 13_000, 25_000, 31_000];
        let map = BlockMap::from_keyframes(&kfs, 35_000);
        for block in map.blocks() {
            assert!(kfs.contains(&block.start_ms), "start must be keyframe: {block:?}");
            if block.end_ms != 35_000 {
                assert!(kfs.contains(&block.end_ms), "end must be keyframe: {block:?}");
            }
        }
        assert_eq!(map.blocks()[0].start_ms, 0);
        assert_eq!(map.blocks()[0].end_ms, 11_000);
    }

    #[test]
    fn last_block_ends_at_eof_and_may_be_short() {
        let kfs = keyframes_every(5, 3); // 0,5,10; duration 12s
        let map = BlockMap::from_keyframes(&kfs, ms(12));
        let last = map.blocks().last().unwrap();
        assert_eq!(last.end_ms, ms(12));
        assert!(last.len_ms() < TARGET_BLOCK_MS);
    }

    #[test]
    fn progressive_map_omits_open_tail_block() {
        let kfs = keyframes_every(5, 3); // 0,5,10
        let complete = BlockMap::from_keyframes_progressive(&kfs, ms(60), true);
        let partial = BlockMap::from_keyframes_progressive(&kfs, ms(60), false);
        assert_eq!(complete.blocks().len(), 2); // 0-10 closed, 10-60 EOF
        assert_eq!(partial.blocks().len(), 1); // only closed 0-10
        assert_eq!(partial.blocks()[0].start_ms, 0);
        assert_eq!(partial.blocks()[0].end_ms, 10_000);
    }

    #[test]
    fn block_lookup_and_parity() {
        let kfs = keyframes_every(5, 7); // 0..30
        let map = BlockMap::from_keyframes(&kfs, ms(30));
        let b0 = map.block_for_time(0).unwrap();
        assert_eq!(b0.index, 0);
        assert!(b0.dense);
        let b1 = map.block_for_time(10_000).unwrap();
        assert_eq!(b1.index, 1);
        assert!(!b1.dense);
        assert!(map.block_for_time(29_999).is_some());
        assert_eq!(
            map.block_for_time(ms(30)).unwrap().index,
            map.blocks().last().unwrap().index
        );
    }

    #[test]
    fn nearest_keyframe_picks_closest_with_earlier_tie() {
        let kfs = vec![0, 5_000, 10_000, 20_000];
        assert_eq!(nearest_keyframe(&kfs, 0), Some(0));
        assert_eq!(nearest_keyframe(&kfs, 2_499), Some(0));
        assert_eq!(nearest_keyframe(&kfs, 2_500), Some(0)); // tie -> earlier
        assert_eq!(nearest_keyframe(&kfs, 2_501), Some(5_000));
        assert_eq!(nearest_keyframe(&kfs, 7_500), Some(5_000)); // tie -> earlier
        assert_eq!(nearest_keyframe(&kfs, 19_999), Some(20_000));
        assert_eq!(nearest_keyframe(&kfs, 99_000), Some(20_000));
        assert_eq!(nearest_keyframe(&[], 10), None);
    }
}
