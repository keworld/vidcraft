//! Playback order (port of `PlaybackOrder`): repeat mode, shuffle bag,
//! stop-after-current and backward history.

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
            RepeatMode::Off => 0,
            RepeatMode::One => 1,
            RepeatMode::All => 2,
        }
    }

    pub fn from_i32(value: i32) -> Option<Self> {
        match value {
            0 => Some(RepeatMode::Off),
            1 => Some(RepeatMode::One),
            2 => Some(RepeatMode::All),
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

/// Decides what plays next/previous across repeat, shuffle and history.
#[derive(Debug)]
pub struct PlaybackOrder {
    repeat_mode: RepeatMode,
    shuffle: bool,
    /// Playlist rows themselves were shuffled in place: playback advances
    /// linearly through them instead of picking random bag indexes.
    items_shuffled: bool,
    stop_after_current: bool,
    known_item_count: i32,
    shuffle_cycle_started: bool,
    shuffle_cycle_exhausted: bool,
    shuffle_bag: Vec<i32>,
    history: Vec<i32>,
    history_cursor: usize,
    has_history: bool,
    rng: Rng,
}

impl PlaybackOrder {
    pub fn new(seed: u32) -> Self {
        Self {
            repeat_mode: RepeatMode::Off,
            shuffle: false,
            items_shuffled: false,
            stop_after_current: false,
            known_item_count: -1,
            shuffle_cycle_started: false,
            shuffle_cycle_exhausted: false,
            shuffle_bag: Vec::new(),
            history: Vec::new(),
            history_cursor: 0,
            has_history: false,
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
        if self.shuffle == enabled {
            return;
        }
        self.shuffle = enabled;
        self.items_shuffled = false;
        self.shuffle_bag.clear();
        self.shuffle_cycle_started = false;
        self.shuffle_cycle_exhausted = false;
    }

    /// RNG shared with playlist permutations (same seeded stream).
    pub fn rng(&mut self) -> &mut Rng {
        &mut self.rng
    }

    /// Mark whether the playlist items themselves are already shuffled in
    /// their display order. Only meaningful while `shuffle` is enabled.
    pub fn set_items_shuffled(&mut self, shuffled: bool) {
        self.items_shuffled = self.shuffle && shuffled;
        self.shuffle_bag.clear();
        self.shuffle_cycle_started = false;
        self.shuffle_cycle_exhausted = false;
        self.history.clear();
        self.history_cursor = 0;
        self.has_history = false;
    }

    pub fn stop_after_current(&self) -> bool {
        self.stop_after_current
    }

    pub fn set_stop_after_current(&mut self, enabled: bool) {
        self.stop_after_current = enabled;
    }

    /// Index that follows `current`, or `None` when playback should stop.
    pub fn next(
        &mut self,
        current: i32,
        item_count: i32,
        reason: PlaybackEndReason,
    ) -> Option<i32> {
        if item_count <= 0 || current < 0 || current >= item_count {
            return None;
        }
        self.synchronize_size(item_count);
        if reason == PlaybackEndReason::EndOfFile && self.stop_after_current {
            return None;
        }
        // Repeat Off: a finished video stops playback; only a manual skip
        // moves to another item.
        if reason == PlaybackEndReason::EndOfFile && self.repeat_mode == RepeatMode::Off {
            return None;
        }
        if reason == PlaybackEndReason::EndOfFile && self.repeat_mode == RepeatMode::One {
            return Some(current);
        }

        if self.shuffle && !self.items_shuffled {
            if !self.shuffle_cycle_started {
                self.fill_shuffle_bag(current, item_count);
                self.shuffle_cycle_started = true;
            } else if self.shuffle_cycle_exhausted {
                if self.repeat_mode != RepeatMode::All {
                    return None;
                }
                self.fill_shuffle_bag(current, item_count);
                self.shuffle_cycle_exhausted = false;
            }
            if self.shuffle_bag.is_empty() {
                if self.repeat_mode == RepeatMode::All {
                    return Some(current);
                }
                self.shuffle_cycle_exhausted = true;
                return None;
            }
            let next_index = self.shuffle_bag.pop().unwrap();
            self.shuffle_cycle_exhausted = self.shuffle_bag.is_empty();
            return Some(next_index);
        }

        if current + 1 < item_count {
            return Some(current + 1);
        }
        if self.repeat_mode == RepeatMode::All {
            return Some(0);
        }
        None
    }

    /// Index that precedes `current`. Restarts the item when it has played
    /// for more than three seconds.
    pub fn previous(&mut self, current: i32, item_count: i32, position: f64) -> Option<i32> {
        if item_count <= 0 || current < 0 || current >= item_count {
            return None;
        }
        self.synchronize_size(item_count);
        if position.is_finite() && position > 3.0 {
            return Some(current);
        }
        if self.shuffle && !self.items_shuffled {
            if self.has_history && self.history_cursor > 0 {
                return Some(self.history[self.history_cursor - 1]);
            }
            return None;
        }
        if current > 0 {
            return Some(current - 1);
        }
        if self.repeat_mode == RepeatMode::All {
            return Some(item_count - 1);
        }
        None
    }

    /// Record a current-item change: trims the shuffle bag and maintains the
    /// backward history.
    pub fn on_current_changed(&mut self, current: i32, item_count: i32) {
        if item_count <= 0 || current < 0 || current >= item_count {
            return;
        }
        self.synchronize_size(item_count);
        if self.shuffle && !self.items_shuffled {
            if let Some(entry) = self.shuffle_bag.iter().position(|index| *index == current) {
                self.shuffle_bag.remove(entry);
            }
            if self.shuffle_cycle_started && self.shuffle_bag.is_empty() {
                self.shuffle_cycle_exhausted = true;
            }
        }
        if self.has_history && self.history[self.history_cursor] == current {
            return;
        }
        if self.has_history {
            let first_forward = self.history_cursor + 1;
            if let Some(existing) = self.history[first_forward..]
                .iter()
                .position(|index| *index == current)
            {
                self.history_cursor = first_forward + existing;
                return;
            }
            for cursor in (1..=self.history_cursor).rev() {
                if self.history[cursor - 1] == current {
                    self.history_cursor = cursor - 1;
                    return;
                }
            }
            self.history.truncate(first_forward);
        }
        self.history.push(current);
        self.history_cursor = self.history.len() - 1;
        self.has_history = true;
    }


    fn synchronize_size(&mut self, item_count: i32) {
        if self.known_item_count == item_count {
            return;
        }
        self.known_item_count = item_count;
        self.shuffle_bag.clear();
        self.shuffle_cycle_started = false;
        self.shuffle_cycle_exhausted = false;
        self.history.clear();
        self.history_cursor = 0;
        self.has_history = false;
    }

    fn fill_shuffle_bag(&mut self, current: i32, item_count: i32) {
        self.shuffle_bag.clear();
        for index in 0..item_count {
            if index != current {
                self.shuffle_bag.push(index);
            }
        }
        self.rng.shuffle(&mut self.shuffle_bag);
    }
}

#[cfg(test)]
#[path = "../tests/playlist/order.rs"]
mod tests;
