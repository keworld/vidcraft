//! UI-side storyboard service: owns the keyframe grid in RAM, the scan child,
//! the results and the small GPU texture window.
//!
//! Flow: `cache -> RAM -> GUI` and `scanner -> RAM`. The GUI never reads the
//! cache, and the service never decodes dense slots: every image shown is a
//! keyframe JPEG with its own PTS.
//!
//! Split by responsibility: [`buffer`] (RAM keyframe grid), [`textures`]
//! (bounded GPU texture window and JPEG decode) and [`persist`] (cache
//! checkpoint/restore); this module owns the scan lifecycle and the lookup.

use std::sync::mpsc::{self, Receiver, Sender};

use super::cache::StoryboardCache;
use super::generator::{GeneratedItem, KeyframeScanner, MAX_DECODE_THREADS};
use super::map::Layout;
use super::types::Generation;

mod buffer;
mod persist;
mod textures;

use buffer::StoryboardBuffer;
use textures::TextureWindow;

pub use persist::cleanup_legacy_cache;
pub use textures::ThumbnailHit;

/// How many scan results are consumed per poll (the UI never stalls on a
/// burst).
const RESULT_BUDGET: usize = 64;
/// Checkpoint after this many new keyframes (resume safety).
const CHECKPOINT_FRAMES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Scan,
    /// Scan child stopped on purpose (a hover preview needs the single child);
    /// the watermark allows resuming later.
    Paused,
    Done,
}

/// Storyboard service: the RAM hub, the scan child and the texture window.
pub struct StoryboardService {
    buffer: StoryboardBuffer,
    scanner: Option<KeyframeScanner>,
    results: Receiver<GeneratedItem>,
    result_tx: Sender<GeneratedItem>,
    next_generation: u64,
    textures: TextureWindow,
    cache: Option<StoryboardCache>,
    /// Keyframes stored since the last cache checkpoint (resume safety).
    pending_keyframes: Vec<u64>,
    /// The keyframe scan reached EOF.
    keyframes_complete: bool,
    /// Everything before this PTS has been scanned (resume watermark).
    scanned_to_ms: u64,
    dirty: bool,
    path: Option<String>,
    /// Decoder threads for the ffmpeg child (Preferences; 1 = default).
    threads: usize,
    phase: Phase,
    /// This instance owns the playing media: its cache entry is pinned so
    /// eviction can never remove it while it is in use.
    pin_active_media: bool,
}

impl Default for StoryboardService {
    fn default() -> Self {
        Self::new()
    }
}

impl StoryboardService {
    pub fn new() -> Self {
        let (result_tx, results) = mpsc::channel();
        Self {
            buffer: StoryboardBuffer::new(),
            scanner: None,
            results,
            result_tx,
            next_generation: 0,
            textures: TextureWindow::new(),
            cache: None,
            pending_keyframes: Vec::new(),
            keyframes_complete: false,
            scanned_to_ms: 0,
            dirty: false,
            path: None,
            threads: 1,
            phase: Phase::Idle,
            pin_active_media: false,
        }
    }

    pub fn set_threads(&mut self, threads: usize) {
        self.threads = threads.clamp(1, MAX_DECODE_THREADS);
    }

    /// Attach the persistent cache. The app opens the real one; unit tests
    /// leave it off (they must not touch the user's cache).
    pub fn set_cache(&mut self, cache: Option<StoryboardCache>) {
        self.cache = cache;
    }

    /// Mark this instance as the playing media's: its cache entry stays
    /// pinned (never evicted) until the media closes. Only the main instance
    /// should set this; preview instances must stay evictable.
    pub fn set_pins_active_media(&mut self, pins: bool) {
        self.pin_active_media = pins;
    }

    /// (Re)start the keyframe grid for a media. The previous scan is
    /// cancelled (killed and reaped) and every old frame/texture is dropped.
    /// A cached grid is restored into RAM: complete means no ffmpeg at all,
    /// partial resumes the scan after the stored watermark.
    pub fn set_media(
        &mut self,
        path: &str,
        media_key: &str,
        duration_ms: u64,
        source_fps: Option<f64>,
    ) {
        let layout = Layout::for_media(duration_ms, source_fps);
        self.set_media_layout(path, media_key, layout);
    }

    /// Open a media for a hover preview: reuse the cached layout when the file
    /// was seen before (thumbnails and previews share one keyframe cache),
    /// else probe duration/frame rate once.
    pub fn set_media_preview(&mut self, path: &str, media_key: &str) -> bool {
        if let Some(layout) = self
            .cache
            .as_ref()
            .and_then(|cache| cache.stored_layout(media_key))
        {
            self.set_media_layout(path, media_key, layout);
            return true;
        }
        let Some(duration_ms) = super::generator::probe_duration_ms(path) else {
            return false;
        };
        let source_fps = super::generator::probe_source_fps(path);
        self.set_media(path, media_key, duration_ms, source_fps);
        true
    }

    pub fn set_media_layout(&mut self, path: &str, media_key: &str, layout: Layout) {
        self.drain_results(usize::MAX);
        self.checkpoint();
        if self.pin_active_media {
            if let Some(cache) = self.cache.as_ref() {
                if let Some(old) = self.buffer.media_key() {
                    if old != media_key {
                        cache.unpin(old);
                    }
                }
            }
        }
        self.scanner = None;
        self.pending_keyframes.clear();
        self.keyframes_complete = false;
        self.scanned_to_ms = 0;
        self.phase = Phase::Idle;
        self.path = Some(path.to_string());
        self.next_generation = self.next_generation.wrapping_add(1);
        let generation = Generation(self.next_generation);
        self.buffer.reset(media_key.to_string(), layout, generation);
        if self.pin_active_media {
            if let Some(cache) = self.cache.as_ref() {
                cache.pin(media_key);
            }
        }
        self.textures.clear();
        while self.results.try_recv().is_ok() {}

        if let Some(restored) =
            persist::restore(&mut self.cache, &mut self.buffer, media_key, layout, generation)
        {
            self.keyframes_complete = restored.complete;
            self.scanned_to_ms = restored.scanned_to_ms;
            if self.keyframes_complete {
                // The whole grid is in RAM: no child at all.
                self.phase = Phase::Done;
                return;
            }
        }
        self.start_scan(generation, path);
    }

    /// Whether a scan child is currently running.
    pub fn is_scanning(&self) -> bool {
        self.phase == Phase::Scan && self.scanner.is_some()
    }

    /// Stop the scan child on purpose (killed and reaped) keeping everything
    /// decoded so far; [`Self::resume_scan`] continues from the watermark.
    pub fn pause_scan(&mut self) {
        if !self.is_scanning() {
            return;
        }
        self.drain_results(usize::MAX);
        self.scanner = None;
        self.phase = Phase::Paused;
        self.checkpoint();
    }

    /// Resume a scan paused by [`Self::pause_scan`].
    pub fn resume_scan(&mut self) {
        if self.phase != Phase::Paused || self.keyframes_complete {
            return;
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        let generation = self.buffer.generation();
        self.start_scan(generation, &path);
    }

    /// Keyframes held in RAM (sorted by PTS).
    pub fn keyframe_count(&self) -> usize {
        self.buffer.loaded_keyframes()
    }

    /// PTS of keyframe `index` (sorted order), without copying the list.
    pub fn keyframe_pts(&self, index: usize) -> Option<u64> {
        self.buffer.keyframes().get(index).map(|(pts, _)| *pts)
    }

    /// Whether the keyframe scan reached EOF.
    pub fn keyframes_complete(&self) -> bool {
        self.keyframes_complete
    }

    /// Whether the active storyboard belongs to `path`.
    pub fn is_current_media(&self, path: &str) -> bool {
        self.path.as_deref() == Some(path)
    }

    fn start_scan(&mut self, generation: Generation, path: &str) {
        self.phase = Phase::Scan;
        let start_ms = (self.scanned_to_ms > 0).then_some(self.scanned_to_ms);
        self.scanner = Some(super::generator::spawn_keyframe_scan(
            super::generator::KeyframeScanRequest {
                generation,
                path: path.to_string(),
                threads: self.threads,
                start_ms,
            },
            self.result_tx.clone(),
        ));
    }

    /// Consume scan results and advance the phase. Called once per UI frame.
    pub fn poll(&mut self) {
        self.drain_results(RESULT_BUDGET);
        if self.pending_keyframes.len() >= CHECKPOINT_FRAMES {
            self.checkpoint();
        }
        let finished = self.scanner.as_ref().is_some_and(KeyframeScanner::is_finished);
        if finished {
            self.drain_results(usize::MAX);
            if self.phase == Phase::Scan {
                // The child ended without a completion message (killed or
                // error): persist the watermark so the next session resumes.
                if !self.keyframes_complete {
                    self.checkpoint();
                    self.phase = Phase::Done;
                }
                self.scanner = None;
            }
        }
    }

    fn drain_results(&mut self, budget: usize) {
        for _ in 0..budget {
            let Ok(item) = self.results.try_recv() else {
                break;
            };
            self.store_generated(item);
        }
    }

    fn store_generated(&mut self, item: GeneratedItem) {
        match item {
            GeneratedItem::Keyframe {
                generation,
                pts_ms,
                width,
                height,
                frame,
            } => {
                if generation != self.buffer.generation() {
                    return;
                }
                if self
                    .buffer
                    .store_keyframe(generation, pts_ms, width, height, frame)
                {
                    self.pending_keyframes.push(pts_ms);
                    self.scanned_to_ms = self.scanned_to_ms.max(pts_ms);
                    self.dirty = true;
                }
            }
            GeneratedItem::KeyframesComplete { generation, .. } => {
                if generation != self.buffer.generation() {
                    return;
                }
                let layout = match self.buffer.layout() {
                    Some(layout) => layout,
                    None => return,
                };
                self.keyframes_complete = true;
                self.scanned_to_ms = layout.duration_ms;
                self.dirty = true;
                self.checkpoint();
                self.phase = Phase::Done;
            }
        }
    }

    /// Identity of the media the current storyboard belongs to, if any.
    pub fn media_key(&self) -> Option<&str> {
        self.buffer.media_key()
    }

    /// Drop the active storyboard without persisting it. Used when the media
    /// changes or the feature is turned off.
    pub fn reset(&mut self) {
        self.scanner = None; // Drop cancels + joins the thread.
        if self.pin_active_media {
            if let Some(cache) = self.cache.as_ref() {
                if let Some(key) = self.buffer.media_key() {
                    cache.unpin(key);
                }
            }
        }
        self.pending_keyframes.clear();
        self.buffer = StoryboardBuffer::new();
        self.textures.clear();
        self.keyframes_complete = false;
        self.scanned_to_ms = 0;
        self.dirty = false;
        self.path = None;
        self.phase = Phase::Idle;
        while self.results.try_recv().is_ok() {}
    }

    /// Disable storyboard activity: cancel the scan and clear runtime state.
    /// Does not persist anything.
    pub fn disable(&mut self) {
        self.reset();
    }
}

impl Drop for StoryboardService {
    fn drop(&mut self) {
        // Queued keyframes still belong to the storyboard: take them so the
        // latest progress is persisted on shutdown.
        self.drain_results(usize::MAX);
        self.checkpoint();
        if self.pin_active_media {
            if let Some(cache) = self.cache.as_ref() {
                if let Some(key) = self.buffer.media_key() {
                    cache.unpin(key);
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "../../tests/storyboard/service.rs"]
mod tests;
