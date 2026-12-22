//! RAM hub of one media: every keyframe PTS plus a bounded window of JPEGs.
//!
//! D10 was updated (user-approved 2026-12-22): the PTS list stays complete in
//! RAM (it is tiny), while the JPEGs are loaded lazily from the persistent
//! cache into a bounded LRU window. Opening a long movie no longer reads every
//! stored keyframe on the UI thread, and RAM no longer grows with the movie.

use std::collections::HashMap;

use crate::storyboard::map::Layout;
use crate::storyboard::types::{Frame, Generation};

/// JPEGs kept in RAM around the played/hovered position.
pub(super) const FRAME_WINDOW: usize = 512;

/// RAM hub of one media: the keyframe PTS grid and the JPEG window.
pub(super) struct StoryboardBuffer {
    media_key: Option<String>,
    layout: Option<Layout>,
    generation: Generation,
    frame_size: Option<(usize, usize)>,
    /// Every keyframe PTS of the media, sorted and unique.
    pts: Vec<u64>,
    /// JPEGs currently in RAM with their last-use stamp (higher = younger).
    frames: HashMap<u64, (Frame, u64)>,
    clock: u64,
}

impl Default for StoryboardBuffer {
    fn default() -> Self {
        Self {
            media_key: None,
            layout: None,
            generation: Generation(0),
            frame_size: None,
            pts: Vec::new(),
            frames: HashMap::new(),
            clock: 0,
        }
    }
}

impl StoryboardBuffer {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Start a new media/generation, dropping every frame and PTS.
    pub(super) fn reset(&mut self, media_key: String, layout: Layout, generation: Generation) {
        self.media_key = Some(media_key);
        self.layout = Some(layout);
        self.generation = generation;
        self.frame_size = None;
        self.pts.clear();
        self.frames.clear();
        self.clock = 0;
    }

    /// Install the PTS grid restored from the cache (JPEGs load lazily).
    pub(super) fn set_grid(&mut self, frame_size: (usize, usize), mut pts: Vec<u64>) {
        pts.sort_unstable();
        pts.dedup();
        self.frame_size = Some(frame_size);
        self.pts = pts;
    }

    pub(super) fn generation(&self) -> Generation {
        self.generation
    }

    pub(super) fn media_key(&self) -> Option<&str> {
        self.media_key.as_deref()
    }

    pub(super) fn layout(&self) -> Option<Layout> {
        self.layout
    }

    /// Frame pixel size of this media (all its frames share it).
    pub(super) fn frame_size(&self) -> Option<(usize, usize)> {
        self.frame_size
    }

    /// Store one keyframe JPEG (PTS ms). Sorted and unique by PTS; `false`
    /// when the generation is stale or the PTS already exists.
    pub(super) fn store_keyframe(
        &mut self,
        generation: Generation,
        pts_ms: u64,
        width: usize,
        height: usize,
        frame: Frame,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        match self.pts.binary_search(&pts_ms) {
            Ok(_) => false,
            Err(index) => {
                self.pts.insert(index, pts_ms);
                self.remember_frame(pts_ms, frame);
                self.frame_size = Some((width, height));
                true
            }
        }
    }

    /// Put a JPEG in the window (scan result or lazy cache load).
    pub(super) fn remember_frame(&mut self, pts_ms: u64, frame: Frame) {
        self.clock += 1;
        self.frames.insert(pts_ms, (frame, self.clock));
        while self.frames.len() > FRAME_WINDOW {
            let Some(oldest) = self
                .frames
                .iter()
                .min_by_key(|(_, (_, stamp))| *stamp)
                .map(|(pts, _)| *pts)
            else {
                break;
            };
            self.frames.remove(&oldest);
        }
    }

    /// Every keyframe PTS, sorted.
    pub(super) fn pts(&self) -> &[u64] {
        &self.pts
    }

    pub(super) fn loaded_keyframes(&self) -> usize {
        self.pts.len()
    }

    pub(super) fn has_frame(&self, pts_ms: u64) -> bool {
        self.frames.contains_key(&pts_ms)
    }

    pub(super) fn frame_at(&self, pts_ms: u64) -> Option<&Frame> {
        self.frames.get(&pts_ms).map(|(frame, _)| frame)
    }

    pub(super) fn last_pts(&self) -> Option<u64> {
        self.pts.last().copied()
    }

    /// Keyframe PTS nearest to `time_ms` (tie prefers the earlier one).
    pub(super) fn nearest_keyframe(&self, time_ms: u64) -> Option<u64> {
        if self.pts.is_empty() {
            return None;
        }
        let index = match self.pts.binary_search(&time_ms) {
            Ok(index) => index,
            Err(0) => 0,
            Err(index) if index >= self.pts.len() => self.pts.len() - 1,
            Err(index) => {
                let before = self.pts[index - 1];
                let after = self.pts[index];
                if time_ms - before <= after - time_ms {
                    index - 1
                } else {
                    index
                }
            }
        };
        Some(self.pts[index])
    }
}
