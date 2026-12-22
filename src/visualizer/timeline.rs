//! Timestamped band frames buffered around the playback position.
//!
//! The worker produces frames at 60 per second; the UI keeps only a window
//! around the audible position (spec: drop older than 0.5 s, read ahead 2 s)
//! and picks the newest frame at or before it.

use std::collections::VecDeque;

/// Frames older than this behind the clock are dropped.
pub const BEHIND_S: f64 = 0.5;
/// The UI reads ahead this much.
pub const AHEAD_S: f64 = 2.0;
/// A timeline further behind than this is restarted (hidden window).
pub const MAX_DRIFT_S: f64 = 5.0;
/// Hard cap on buffered frames (memory backstop: ~5 s at 60 fps).
pub const CAPACITY: usize = 300;

/// One analyzed window: its center time (media seconds), band levels and the
/// downsampled waveform.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineFrame {
    pub time: f64,
    pub bands: Vec<f32>,
    pub waveform: Vec<f32>,
}

/// Ordered buffer of analyzed frames.
#[derive(Debug, Default)]
pub struct Timeline {
    frames: VecDeque<TimelineFrame>,
}

impl Timeline {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a frame. Non-finite times and frames not newer than the last
    /// one are ignored (the decoder can only move forward).
    pub fn push(&mut self, frame: TimelineFrame) {
        if !frame.time.is_finite() {
            return;
        }
        if self
            .frames
            .back()
            .is_some_and(|last| frame.time <= last.time)
        {
            return;
        }
        self.frames.push_back(frame);
        while self.frames.len() > CAPACITY {
            self.frames.pop_front();
        }
    }

    /// Drop frames older than `time - BEHIND_S`, always keeping the newest
    /// frame: when the decoder lags behind the clock, the last known spectrum
    /// is still the best thing to show.
    pub fn drop_before(&mut self, time: f64) {
        let floor = time - BEHIND_S;
        while self.frames.len() > 1 && self.frames.front().is_some_and(|frame| frame.time < floor) {
            self.frames.pop_front();
        }
    }

    /// Newest frame at or before `time` (what is audible right now).
    pub fn frame_at(&self, time: f64) -> Option<&TimelineFrame> {
        self.frames.iter().rev().find(|frame| frame.time <= time)
    }

    /// Time of the newest buffered frame.
    pub fn horizon(&self) -> Option<f64> {
        self.frames.back().map(|frame| frame.time)
    }

    /// More data is needed to cover the read-ahead window.
    pub fn needs_data(&self, time: f64) -> bool {
        self.horizon()
            .is_none_or(|horizon| horizon < time + AHEAD_S)
    }

    /// The buffered data is too far behind the clock (window was hidden).
    pub fn drifted(&self, time: f64) -> bool {
        self.horizon()
            .is_some_and(|horizon| horizon < time - MAX_DRIFT_S)
    }

    pub fn clear(&mut self) {
        self.frames.clear();
    }
}

#[cfg(test)]
#[path = "../tests/visualizer/timeline.rs"]
mod tests;
