//! Core state of the storyboard service shared by its extensions.

use std::sync::mpsc::{Receiver, Sender};

use super::super::cache::StoryboardCache;
use super::super::generator::{GeneratedItem, KeyframeScanner};
use super::buffer::StoryboardBuffer;
use super::textures::{DecodeWorker, TextureWindow};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Idle,
    Scan,
    /// Scan child stopped on purpose (a hover preview needs the single child);
    /// the watermark allows resuming later.
    Paused,
    Done,
}

/// Storyboard service: the RAM hub, the scan child and the texture window.
pub struct StoryboardService {
    pub(super) buffer: StoryboardBuffer,
    pub(super) scanner: Option<KeyframeScanner>,
    pub(super) results: Receiver<GeneratedItem>,
    pub(super) result_tx: Sender<GeneratedItem>,
    pub(super) next_generation: u64,
    pub(super) textures: TextureWindow,
    /// Off-thread JPEG decoder (lazily started).
    pub(super) decoder: Option<DecodeWorker>,
    pub(super) cache: Option<std::rc::Rc<std::cell::RefCell<StoryboardCache>>>,
    /// Keyframes stored since the last cache checkpoint (resume safety).
    pub(super) pending_keyframes: Vec<u64>,
    /// The keyframe scan reached EOF.
    pub(super) keyframes_complete: bool,
    /// Everything before this PTS has been scanned (resume watermark).
    pub(super) scanned_to_ms: u64,
    pub(super) dirty: bool,
    pub(super) path: Option<String>,
    /// Decoder threads for the ffmpeg child (Preferences; 1 = default).
    pub(super) threads: usize,
    pub(super) phase: Phase,
    /// This instance owns the playing media: its cache entry is pinned so
    /// eviction can never remove it while it is in use.
    pub(super) pin_active_media: bool,
}

