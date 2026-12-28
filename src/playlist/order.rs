//! Playback order (port of `PlaybackOrder`): repeat mode, stop-after-current
//! and the shared shuffle RNG.
//!
//! Playback always follows the visible row order (`current + 1` on next,
//! `current - 1` on previous). Shuffle order is applied to the playlist rows
//! themselves by `PlaylistController`, so the rows on screen are the sequence
//! that plays.

/// Repeat mode of the playlist (also the UI-facing enum in `actions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatMode {
    Off,
    One,
    All,
}

impl RepeatMode {
    /// Numeric form stored in settings (same order as the source enum).
    pub fn as_i32(self) -> i32 {
        match self {
            Self::Off => 0,
            Self::One => 1,
            Self::All => 2,
        }
    }

    pub fn from_i32(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::Off),
            1 => Some(Self::One),
            2 => Some(Self::All),
            _ => None,
        }
    }
}

/// Why playback of the current item ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackEndReason {
    EndOfFile,
    Manual,
}

/// Small deterministic RNG (xorshift64*) so shuffle order is reproducible
/// from a seed in tests, like `std::mt19937` in the source.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u32) -> Self {
        Self(u64::from(seed) | 1)
    }

    fn next_u32(&mut self) -> u32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
    }

    fn below(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        self.next_u32() as usize % bound
    }

    /// In-place Fisher-Yates shuffle.
    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = self.below(i + 1);
            items.swap(i, j);
        }
    }
}

/// Decides what plays next/previous across repeat, stop-after-current and
/// the current playlist row order.
#[derive(Debug)]
pub struct PlaybackOrder {
    repeat_mode: RepeatMode,
    /// Shuffle toggle state. When on, playlist rows are shuffled in place by
    /// the controller, so advancing rows is advancing the shuffle order.
    shuffle: bool,
    stop_after_current: bool,
    rng: Rng,
}

impl PlaybackOrder {
    pub fn new(seed: u32) -> Self {
        Self {
            repeat_mode: RepeatMode::Off,
            shuffle: false,
            stop_after_current: false,
            rng: Rng::new(seed),
        }
    }

    pub fn repeat_mode(&self) -> RepeatMode {
        self.repeat_mode
    }

    pub fn set_repeat_mode(&mut self, mode: RepeatMode) {
        self.repeat_mode = mode;
    }

    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    pub fn set_shuffle(&mut self, enabled: bool) {
        self.shuffle = enabled;
    }

    /// RNG shared with playlist permutations (same seeded stream).
    pub fn rng(&mut self) -> &mut Rng {
        &mut self.rng
    }

    pub fn stop_after_current(&self) -> bool {
        self.stop_after_current
    }

    pub fn set_stop_after_current(&mut self, enabled: bool) {
        self.stop_after_current = enabled;
    }

    /// Row that follows `current`, or `None` when playback should stop.
    pub fn next(
        &mut self,
        current: i32,
        item_count: i32,
        reason: PlaybackEndReason,
    ) -> Option<i32> {
        if item_count <= 0 || current < 0 || current >= item_count {
            return None;
        }
        if reason == PlaybackEndReason::EndOfFile && self.stop_after_current {
            return None;
        }
        // Repeat Off: a finished video stops playback; only a manual skip
        // moves to another item (N032).
        if reason == PlaybackEndReason::EndOfFile && self.repeat_mode == RepeatMode::Off {
            return None;
        }
        if reason == PlaybackEndReason::EndOfFile && self.repeat_mode == RepeatMode::One {
            return Some(current);
        }
        if current + 1 < item_count {
            return Some(current + 1);
        }
        if self.repeat_mode == RepeatMode::All {
            return Some(0);
        }
        None
    }

    /// Row that precedes `current` in display order. Restarts the item when
    /// it has played for more than three seconds.
    pub fn previous(&mut self, current: i32, item_count: i32, position: f64) -> Option<i32> {
        if item_count <= 0 || current < 0 || current >= item_count {
            return None;
        }
        if position.is_finite() && position > 3.0 {
            return Some(current);
        }
        if current > 0 {
            return Some(current - 1);
        }
        if self.repeat_mode == RepeatMode::All {
            return Some(item_count - 1);
        }
        None
    }
}

#[cfg(test)]
#[path = "../tests/playlist/order.rs"]
mod tests;
