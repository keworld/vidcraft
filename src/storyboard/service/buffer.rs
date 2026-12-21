//! RAM hub of one media: the keyframe grid sorted by PTS.

use crate::storyboard::map::Layout;
use crate::storyboard::types::{Frame, Generation};

/// RAM hub of one media: the keyframe grid sorted by PTS.
pub(super) struct StoryboardBuffer {
    media_key: Option<String>,
    layout: Option<Layout>,
    generation: Generation,
    frame_size: Option<(usize, usize)>,
    keyframes: Vec<(u64, Frame)>,
}

impl Default for StoryboardBuffer {
    fn default() -> Self {
        Self {
            media_key: None,
            layout: None,
            generation: Generation(0),
            frame_size: None,
            keyframes: Vec::new(),
        }
    }
}

impl StoryboardBuffer {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Start a new media/generation, dropping every frame.
    pub(super) fn reset(&mut self, media_key: String, layout: Layout, generation: Generation) {
        self.media_key = Some(media_key);
        self.layout = Some(layout);
        self.generation = generation;
        self.frame_size = None;
        self.keyframes.clear();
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
        match self.keyframes.binary_search_by_key(&pts_ms, |(pts, _)| *pts) {
            Ok(_) => false,
            Err(index) => {
                self.keyframes.insert(index, (pts_ms, frame));
                self.frame_size = Some((width, height));
                true
            }
        }
    }

    pub(super) fn keyframes(&self) -> &[(u64, Frame)] {
        &self.keyframes
    }

    pub(super) fn loaded_keyframes(&self) -> usize {
        self.keyframes.len()
    }

    pub(super) fn frame_at(&self, pts_ms: u64) -> Option<&Frame> {
        let index = self
            .keyframes
            .binary_search_by_key(&pts_ms, |(pts, _)| *pts)
            .ok()?;
        Some(&self.keyframes[index].1)
    }

    pub(super) fn last_pts(&self) -> Option<u64> {
        self.keyframes.last().map(|(pts, _)| *pts)
    }

    /// Keyframe PTS nearest to `time_ms` (tie prefers the earlier one).
    pub(super) fn nearest_keyframe(&self, time_ms: u64) -> Option<u64> {
        if self.keyframes.is_empty() {
            return None;
        }
        let index = match self
            .keyframes
            .binary_search_by_key(&time_ms, |(pts, _)| *pts)
        {
            Ok(index) => index,
            Err(0) => 0,
            Err(index) if index >= self.keyframes.len() => self.keyframes.len() - 1,
            Err(index) => {
                let before = self.keyframes[index - 1].0;
                let after = self.keyframes[index].0;
                if time_ms - before <= after - time_ms {
                    index - 1
                } else {
                    index
                }
            }
        };
        Some(self.keyframes[index].0)
    }
}
