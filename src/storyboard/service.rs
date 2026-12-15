//! In-memory storyboard slots of the active media. RAM only: no thumbnail or
//! storyboard file is ever written to disk.

use super::map::{Layout, FRAME_BYTES};

/// One decoded RGBA frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub rgba: Vec<u8>,
}

impl Frame {
    /// Only frames of the fixed thumbnail size are accepted.
    pub fn new(rgba: Vec<u8>) -> Option<Self> {
        (rgba.len() == FRAME_BYTES).then_some(Self { rgba })
    }
}

/// Media generation: results from an older generation are ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Generation(pub u64);

/// RAM-only slots of the active media.
#[derive(Debug, Default)]
pub struct StoryboardBuffer {
    generation: Generation,
    media_key: Option<String>,
    layout: Option<Layout>,
    slots: Vec<Option<Frame>>,
}

impl StoryboardBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start a new media/generation, dropping every frame.
    pub fn reset(&mut self, media_key: String, layout: Layout, generation: Generation) {
        self.media_key = Some(media_key);
        self.layout = Some(layout);
        self.generation = generation;
        self.slots = vec![None; layout.slot_count];
    }

    pub fn generation(&self) -> Generation {
        self.generation
    }

    pub fn media_key(&self) -> Option<&str> {
        self.media_key.as_deref()
    }

    pub fn layout(&self) -> Option<Layout> {
        self.layout
    }

    /// Store a frame; false when it is stale (old generation) or out of range.
    pub fn store(&mut self, generation: Generation, slot: usize, frame: Frame) -> bool {
        if generation != self.generation {
            return false;
        }
        let Some(target) = self.slots.get_mut(slot) else {
            return false;
        };
        *target = Some(frame);
        true
    }

    pub fn frame(&self, slot: usize) -> Option<&Frame> {
        self.slots.get(slot)?.as_ref()
    }

    pub fn loaded(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> Frame {
        Frame::new(vec![1; FRAME_BYTES]).unwrap()
    }

    #[test]
    fn only_full_size_frames_are_accepted() {
        assert!(Frame::new(vec![0; FRAME_BYTES]).is_some());
        assert!(Frame::new(vec![0; FRAME_BYTES - 1]).is_none());
    }

    #[test]
    fn reset_allocates_one_slot_per_interval() {
        let layout = Layout::for_duration(60_000);
        let mut buffer = StoryboardBuffer::new();
        buffer.reset("file".to_string(), layout, Generation(1));
        assert_eq!(buffer.generation(), Generation(1));
        assert_eq!(buffer.media_key(), Some("file"));
        assert_eq!(buffer.layout(), Some(layout));
        assert_eq!(buffer.loaded(), 0);
    }

    #[test]
    fn stale_generations_and_out_of_range_slots_are_rejected() {
        let layout = Layout::for_duration(60_000);
        let mut buffer = StoryboardBuffer::new();
        buffer.reset("file".to_string(), layout, Generation(2));
        assert!(buffer.store(Generation(2), 0, frame()));
        assert_eq!(buffer.loaded(), 1);
        assert!(buffer.frame(0).is_some());
        // A result from the previous media is ignored.
        assert!(!buffer.store(Generation(1), 1, frame()));
        assert_eq!(buffer.loaded(), 1);
        // Out of range.
        assert!(!buffer.store(Generation(2), layout.slot_count, frame()));
        // A new reset drops everything.
        buffer.reset("other".to_string(), layout, Generation(3));
        assert_eq!(buffer.loaded(), 0);
        assert!(buffer.frame(0).is_none());
    }
}
