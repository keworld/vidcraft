//! In-memory storyboard service: every frame of the active media is kept in
//! RAM (the working set, no RAM budget by policy), while only a small window
//! of GPU textures is uploaded around the pointer. Hover is a slot lookup - no
//! decode, seek or file IO ever happens on the hover path. Storyboards are
//! also persisted in a SQLite cache (2 GiB LRU, checkpointed while decoding)
//! so reopening a video resumes instead of decoding it again.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, Receiver, Sender};

use egui::TextureHandle;

use super::cache::{CachedStoryboardV2, StoredMeta, StoryboardCache};
use super::generator::{
    Frame, GeneratedItem, GeneratorV2, MAX_DECODE_THREADS,
};
use super::map::Layout;
use super::policy::fallback_allowed;

/// Media generation: results from an older generation are ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Generation(pub u64);

/// GPU textures kept uploaded at once (the frames themselves all stay in RAM,
/// so this only bounds VRAM, not the storyboard).
const TEXTURE_WINDOW: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum TextureKey {
    Slot(usize),
    Keyframe(u64),
}

/// How many generated frames are stored per UI frame (bounded memcpy work).
const RESULT_BUDGET: usize = 64;
/// New frames between two cache checkpoints. Bounds the work lost if the app
/// is killed: with 64 frames a resume repeats at most a fraction of a second.
const CHECKPOINT_FRAMES: usize = 64;

/// RAM-only frame store of the active media.
#[derive(Default)]
pub struct StoryboardBuffer {
    generation: Generation,
    media_key: Option<String>,
    layout: Option<Layout>,
    frame_size: Option<(usize, usize)>,
    slots: Vec<Option<Frame>>,           // dense slot frames (RAM)
    keyframes: Vec<(u64, Frame)>,        // sorted by pts_ms
    loaded_dense: usize,
    loaded_keyframes: usize,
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
        self.frame_size = None;
        self.slots = (0..layout.slot_count).map(|_| None).collect();
        self.keyframes.clear();
        self.loaded_dense = 0;
        self.loaded_keyframes = 0;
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

    /// Frame pixel size of this media (all its frames share it).
    pub fn frame_size(&self) -> Option<(usize, usize)> {
        self.frame_size
    }

    /// Store one dense frame; false when stale or out of range.
    pub fn store(
        &mut self,
        generation: Generation,
        slot: usize,
        width: usize,
        height: usize,
        frame: Frame,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        let Some(target) = self.slots.get_mut(slot) else {
            return false;
        };
        if target.is_none() {
            self.loaded_dense += 1;
        }
        *target = Some(frame);
        self.frame_size = Some((width, height));
        true
    }

    /// Store a keyframe (PTS ms). Keeps sorted unique by pts.
    pub fn store_keyframe(&mut self, generation: Generation, pts_ms: u64, width: usize, height: usize, frame: Frame) -> bool {
        if generation != self.generation {
            return false;
        }
        match self.keyframes.binary_search_by_key(&pts_ms, |(p, _)| *p) {
            Ok(_) => {}
            Err(i) => {
                self.keyframes.insert(i, (pts_ms, frame));
                self.loaded_keyframes += 1;
                self.frame_size = Some((width, height));
            }
        }
        true
    }

    pub fn frame(&self, slot: usize) -> Option<&Frame> {
        self.slots.get(slot)?.as_ref()
    }

    pub fn keyframes(&self) -> &[(u64, Frame)] {
        &self.keyframes
    }

    pub fn loaded(&self) -> usize {
        self.loaded_dense
    }

    pub fn loaded_keyframes(&self) -> usize {
        self.loaded_keyframes
    }

    /// Stored frames by slot (`Some` = filled). Read by the cache.
    pub fn slots(&self) -> &[Option<Frame>] {
        &self.slots
    }
}

/// One hover hit: the exact time of the slot image and its texture.
#[derive(Clone)]
pub struct ThumbnailHit {
    pub time: f64,
    pub texture: TextureHandle,
}

/// UI-side storyboard service: owns the RAM buffer, the generator, the results
/// and the small GPU texture window.
pub struct StoryboardService {
    buffer: StoryboardBuffer,
    generator: Option<GeneratorV2>,
    results: Receiver<GeneratedItem>,
    result_tx: Sender<GeneratedItem>,
    next_generation: u64,
    textures: HashMap<TextureKey, TextureHandle>,
    texture_order: VecDeque<TextureKey>,
    cache: Option<StoryboardCache>,
    /// Slots stored since the last cache checkpoint (resume safety).
    pending_slots: Vec<usize>,
    /// Decoder threads for the ffmpeg child (Preferences; 1 = default).
    threads: usize,
    /// Whether the keyframe phase is complete (from cache/meta).
    keyframes_complete: bool,
    dirty: bool,
    // v2 runtime state
    path: Option<String>,
    keyframes_ms: Vec<u64>,
    block_map: super::blocks::BlockMap,
    phase: Phase,
    dense_ranges: Vec<super::policy::Range>,
    dense_batch_index: usize,
    pending_keyframes: Vec<u64>,
    active_dense_batch: Vec<super::policy::Range>,
    dense_batch_failures: usize,
    /// Keyframe-only mode: never dense-decode; hover uses the nearest keyframe.
    keyframe_only: bool,
}

/// Test-only count of dense ffmpeg batches spawned (one child per batch).
#[cfg(test)]
static DENSE_SPAWNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    KeyframeScan,
    DenseFill,
    Done,
}

impl StoryboardService {
    pub fn new() -> Self {
        let (result_tx, results) = mpsc::channel();
        Self {
            buffer: StoryboardBuffer::new(),
            generator: None,
            results,
            result_tx,
            next_generation: 0,
            textures: HashMap::new(),
            texture_order: VecDeque::new(),
            cache: None,
            pending_slots: Vec::new(),
            threads: 1,
            keyframes_complete: false,
            dirty: false,
            path: None,
            keyframes_ms: Vec::new(),
            block_map: super::blocks::BlockMap::default(),
            phase: Phase::Idle,
            dense_ranges: Vec::new(),
            dense_batch_index: 0,
            pending_keyframes: Vec::new(),
            active_dense_batch: Vec::new(),
            dense_batch_failures: 0,
            keyframe_only: false,
        }
    }

    /// Decoder threads used by the next ffmpeg child (clamped to [1, 8]).
    pub fn set_threads(&mut self, threads: usize) {
        self.threads = threads.clamp(1, MAX_DECODE_THREADS);
    }

    /// Keyframe-only storyboard: phase B never runs; hover shows the nearest
    /// keyframe (its exact time is what a click commits).
    pub fn set_keyframe_only(&mut self, keyframe_only: bool) {
        self.keyframe_only = keyframe_only;
    }

    pub fn keyframe_only(&self) -> bool {
        self.keyframe_only
    }

    /// Attach the persistent cache. The app opens the real one; unit tests
    /// leave it off (they must not touch the user's cache).
    pub fn set_cache(&mut self, cache: Option<StoryboardCache>) {
        self.cache = cache;
    }

    /// (Re)start generation for a media. The previous generator is cancelled
    /// (killed and reaped) and every old frame/texture is dropped. A cached
    /// storyboard is restored: complete means no ffmpeg at all, partial means
    /// generation resumes after the restored slots.
    pub fn set_media(
        &mut self,
        path: &str,
        media_key: &str,
        duration_ms: u64,
        source_fps: Option<f64>,
    ) {
        self.drain_results(usize::MAX);
        self.checkpoint();
        self.save_if_complete();
        self.generator = None;
        self.pending_slots.clear();
        self.pending_keyframes.clear();
        self.keyframes_complete = false;
        self.keyframes_ms.clear();
        self.block_map = super::blocks::BlockMap::default();
        self.dense_ranges.clear();
        self.dense_batch_index = 0;
        self.phase = Phase::Idle;
        self.path = Some(path.to_string());
        self.next_generation = self.next_generation.wrapping_add(1);
        let generation = Generation(self.next_generation);
        let layout = Layout::for_media(duration_ms, source_fps);
        self.buffer.reset(media_key.to_string(), layout, generation);
        self.textures.clear();
        self.texture_order.clear();
        while self.results.try_recv().is_ok() {}

        // Prefer new v2 cache model.
        if let Some(cached) = self.cache.as_mut().and_then(|cache| cache.load_v2(media_key, layout)) {
            self.apply_cached_v2(generation, cached);
            self.keyframes_ms = self.buffer.keyframes().iter().map(|(p, _)| *p).collect();
            if !self.keyframes_ms.is_empty() {
                self.block_map = if self.keyframes_complete {
                    super::blocks::BlockMap::from_keyframes(&self.keyframes_ms, layout.duration_ms)
                } else {
                    super::blocks::BlockMap::from_keyframes_progressive(&self.keyframes_ms, layout.duration_ms, false)
                };
            }
            if self.keyframes_complete && !self.block_map.is_empty() {
                self.start_dense_phase(generation, path, layout);
            } else if !self.keyframes_complete {
                self.start_keyframe_scan(generation, path, layout);
            } else {
                self.phase = Phase::Done;
            }
            return;
        }

        // Legacy cache entry (old full-cache model) is treated as stale by v2 loader.
        // Start fresh with keyframe scan.
        self.start_keyframe_scan(generation, path, layout);
    }

    fn keyframe_resume_start_ms(&self) -> Option<u64> {
        if self.keyframes_ms.is_empty() {
            None
        } else {
            // Resume watermark (A6): restart from last known keyframe.
            self.keyframes_ms.iter().copied().max()
        }
    }

    fn start_keyframe_scan(&mut self, generation: Generation, path: &str, layout: Layout) {
        self.phase = Phase::KeyframeScan;
        let start_ms = self.keyframe_resume_start_ms();
        self.generator = Some(super::generator::spawn_keyframe_scan(
            super::generator::KeyframeScanRequest {
                generation,
                path: path.to_string(),
                layout,
                threads: self.threads,
                start_ms,
            },
            self.result_tx.clone(),
        ));
    }

    fn start_dense_phase(&mut self, generation: Generation, path: &str, layout: Layout) {
        if self.keyframe_only {
            // Keyframe-only mode: no dense decode at all.
            self.dense_ranges.clear();
            self.dense_batch_index = 0;
            self.active_dense_batch.clear();
            self.phase = Phase::Done;
            self.persist_v2_meta();
            return;
        }
        // D10/D11: phase B fills the WHOLE storyboard in RAM, not just dense
        // blocks; the dense/sparse split only decides what is written to cache.
        self.dense_ranges = self.compute_missing_dense_ranges(layout);
        self.dense_batch_index = 0;
        self.dense_batch_failures = 0;
        self.active_dense_batch.clear();
        if self.dense_ranges.is_empty() {
            self.phase = Phase::Done;
            self.persist_v2_meta();
            return;
        }
        self.phase = Phase::DenseFill;
        self.spawn_next_dense_batch(generation, path, layout);
    }

    /// Missing slot runs for phase B. Every slot is needed in RAM; only the
    /// cache write policy distinguishes dense blocks from sparse ones.
    fn compute_missing_dense_ranges(&self, layout: Layout) -> Vec<super::policy::Range> {
        let needs_every_slot = vec![true; layout.slot_count];
        let present: Vec<bool> = (0..layout.slot_count)
            .map(|slot| self.buffer.frame(slot).is_some())
            .collect();
        super::policy::missing_dense_runs(&needs_every_slot, &present)
    }

    /// Requested ranges that should be retried.
    ///
    /// I12: a frame-count deviation is accepted when the PTS mapping is
    /// consistent (source-fps rounding leaves gaps at range boundaries on
    /// 23.976/29.97). A range is retried only when nothing was delivered or
    /// the output was truncated (the last needed slot is missing), which means
    /// the child crashed or its output was cut.
    fn unacceptable_missing_in_ranges(
        &self,
        ranges: &[super::policy::Range],
        layout: Layout,
    ) -> Vec<super::policy::Range> {
        let mut failed = Vec::new();
        for range in ranges {
            let mut needed = 0usize;
            let mut missing = 0usize;
            let mut last_needed: Option<usize> = None;
            for slot in range.start_slot..range.end_slot.min(layout.slot_count) {
                needed += 1;
                last_needed = Some(slot);
                if self.buffer.frame(slot).is_none() {
                    missing += 1;
                }
            }
            if needed == 0 {
                continue;
            }
            let truncated = last_needed.is_some_and(|slot| self.buffer.frame(slot).is_none());
            if missing == needed || truncated {
                failed.push(*range);
            }
        }
        failed
    }

    /// Replace pending batches with (optionally) the ranges that must be
    /// retried, followed by the ranges not processed yet.
    fn requeue_missing_dense_ranges(
        &mut self,
        missing: Vec<super::policy::Range>,
        _layout: Layout,
        include_missing: bool,
    ) {
        let batches = super::policy::chunk_ranges(&self.dense_ranges, super::policy::MAX_RANGES_PER_CHILD);
        let remaining = if self.dense_batch_index < batches.len() {
            batches[self.dense_batch_index..].iter().flatten().copied().collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let mut new_ranges = Vec::new();
        if include_missing {
            new_ranges.extend(missing);
        }
        new_ranges.extend(remaining);
        self.dense_ranges = new_ranges;
        self.dense_batch_index = 0;
        self.active_dense_batch.clear();
    }

    fn spawn_next_dense_batch(&mut self, generation: Generation, path: &str, layout: Layout) {
        let batches = super::policy::chunk_ranges(&self.dense_ranges, super::policy::MAX_RANGES_PER_CHILD);
        if self.dense_batch_index >= batches.len() {
            self.generator = None;
            self.active_dense_batch.clear();
            self.phase = Phase::Done;
            return;
        }
        let ranges = batches[self.dense_batch_index].clone();
        self.dense_batch_index += 1;
        #[cfg(test)]
        DENSE_SPAWNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.active_dense_batch = ranges.clone();
        self.generator = Some(super::generator::spawn_dense_batch(
            super::generator::DenseBatchRequest {
                generation,
                path: path.to_string(),
                layout,
                ranges,
                keyframes_ms: self.keyframes_ms.clone(),
                threads: self.threads,
            },
            self.result_tx.clone(),
        ));
    }

    fn apply_cached_v2(&mut self, generation: Generation, cached: CachedStoryboardV2) {
        let (thumb_w, thumb_h) = cached.thumb;
        self.keyframes_complete = cached.meta.keyframes_complete;
        if self.keyframe_only {
            // Keyframe-only keeps no dense frames in RAM; a toggle back
            // reloads them from the cache on restart.
        } else {
            for (slot, frame) in cached.dense_frames.into_iter().enumerate() {
                if let Some(frame) = frame {
                    self.buffer.store(generation, slot, thumb_w, thumb_h, frame);
                }
            }
        }
        for (pts_ms, frame) in cached.keyframes {
            self.buffer.store_keyframe(generation, pts_ms, thumb_w, thumb_h, frame);
        }
        self.dirty = false;
    }

    fn persist_v2_meta(&mut self) {
        let Some(cache) = self.cache.as_mut() else { return; };
        let (Some(layout), Some(key), Some(thumb)) = (
            self.buffer.layout(),
            self.buffer.media_key(),
            self.buffer.frame_size().or(Some((0, 0))),
        ) else { return; };
        // only persist when we know frame size; if unknown, skip until frames arrive
        if thumb == (0, 0) { return; }
        let block_map_for_store = if self.keyframes_complete {
            self.block_map.clone()
        } else {
            super::blocks::BlockMap::from_keyframes_progressive(
                &self.keyframes_ms,
                layout.duration_ms,
                false,
            )
        };
        let blocks: Vec<(u64, u64, bool)> = block_map_for_store
            .blocks()
            .iter()
            .map(|b| (b.start_ms, b.end_ms, b.dense))
            .collect();
        let scanned_to_ms = if self.keyframes_complete {
            layout.duration_ms
        } else {
            self.keyframes_ms.iter().copied().max().unwrap_or(0)
        };
        let meta = StoredMeta {
            blocks,
            keyframes: self.keyframes_ms.clone(),
            keyframes_complete: self.keyframes_complete,
            keyframes_scanned_to_ms: scanned_to_ms,
            dense_scanned_to_ms: 0,
        };
        // Policy (D15/I1/I2): dense JPEGs only for dense blocks, keyframe
        // JPEGs only for sparse blocks; only the frames decoded since the
        // last checkpoint are written.
        let dense_pending: Vec<(usize, &Frame)> = self
            .pending_slots
            .iter()
            .filter_map(|slot| {
                let frame = self.buffer.frame(*slot)?;
                let time_ms = (layout.time_for_slot(*slot) * 1000.0).round() as u64;
                let dense = block_map_for_store
                    .block_for_time(time_ms)
                    .map(|b| b.dense)
                    .unwrap_or(true);
                super::policy::should_store_dense(dense).then_some((*slot, frame))
            })
            .collect();
        let keyframes = self.buffer.keyframes();
        let keyframe_pending: Vec<(u64, &Frame)> = self
            .pending_keyframes
            .iter()
            .filter_map(|pts| {
                let idx = keyframes.binary_search_by_key(pts, |(p, _)| *p).ok()?;
                let frame = &keyframes[idx].1;
                let dense = block_map_for_store
                    .block_for_time(*pts)
                    .map(|b| b.dense)
                    .unwrap_or(true);
                // Keyframe-only mode keeps every keyframe; otherwise only sparse blocks.
                (self.keyframe_only || super::policy::should_store_keyframe(dense))
                    .then_some((*pts, frame))
            })
            .collect();
        match cache.checkpoint_v2(
            key,
            layout,
            thumb,
            &dense_pending,
            &keyframe_pending,
            &meta,
        ) {
            Ok(()) => {
                self.dirty = false;
                self.pending_slots.clear();
                self.pending_keyframes.clear();
            }
            Err(error) => {
                eprintln!("vidcraft: storyboard cache v2 write failed: {error}");
            }
        }
    }

    /// Store freshly generated frames (bounded per call so the UI never
    /// stalls on a burst). Persists the storyboard once generation finishes.
    pub fn poll(&mut self) {
        self.drain_results(RESULT_BUDGET);
        if self.pending_slots.len() >= CHECKPOINT_FRAMES
            || self.pending_keyframes.len() >= CHECKPOINT_FRAMES
        {
            self.checkpoint();
        }
        let finished = self.generator.as_ref().is_some_and(GeneratorV2::is_finished);
        if finished {
            self.drain_results(usize::MAX);
            if self.phase == Phase::DenseFill {
                if let (Some(path), Some(layout)) = (self.path.clone(), self.buffer.layout()) {
                    let generation = self.buffer.generation();
                    let missing = self.unacceptable_missing_in_ranges(&self.active_dense_batch, layout);
                    if missing.is_empty() {
                        self.dense_batch_failures = 0;
                        // Persist progress after a successful batch.
                        self.persist_v2_meta();
                        self.spawn_next_dense_batch(generation, &path, layout);
                        if self.phase == Phase::Done {
                            self.checkpoint();
                            self.save_if_complete();
                            self.generator = None;
                        }
                    } else {
                        // D16: mismatch/failure -> retry smaller, then fallback, then skip for session.
                        self.dense_batch_failures += 1;
                        if self.dense_batch_failures == 1 && self.active_dense_batch.len() > 1 {
                            // Split: retry the failed ranges as smaller batches.
                            self.requeue_missing_dense_ranges(missing, layout, true);
                            self.spawn_next_dense_batch(generation, &path, layout);
                        } else if self.dense_batch_failures <= 3 {
                            // Retry once more (ranges are already single).
                            self.requeue_missing_dense_ranges(missing, layout, true);
                            self.spawn_next_dense_batch(generation, &path, layout);
                        } else {
                            // Give up on these ranges for this session (bounded), continue the rest.
                            eprintln!("vidcraft: storyboard dense batch skipped after retries: {missing:?}");
                            self.dense_batch_failures = 0;
                            self.requeue_missing_dense_ranges(Vec::new(), layout, false);
                            self.spawn_next_dense_batch(generation, &path, layout);
                            if self.phase == Phase::Done {
                                self.persist_v2_meta();
                                self.generator = None;
                            }
                        }
                    }
                } else {
                    self.phase = Phase::Done;
                    self.generator = None;
                }
            } else if self.phase == Phase::KeyframeScan {
                // If the scan thread finished without a completion message, persist
                // the watermark so the next session resumes instead of rescanning.
                if !self.keyframes_complete {
                    self.persist_v2_meta();
                    self.phase = Phase::Done;
                    self.generator = None;
                }
            } else {
                self.checkpoint();
                self.save_if_complete();
                self.generator = None;
            }
        }
    }

    fn store_generated(&mut self, item: GeneratedItem) {
        match item {
            GeneratedItem::DenseFrame(generated) => {
                if generated.generation != self.buffer.generation() {
                    return;
                }
                let slot = generated.slot;
                if self.buffer.store(
                    generated.generation,
                    slot,
                    generated.width,
                    generated.height,
                    generated.frame,
                ) {
                    self.pending_slots.push(slot);
                    self.dirty = true;
                }
            }
            GeneratedItem::Keyframe { generation, pts_ms, width, height, frame } => {
                if generation != self.buffer.generation() {
                    return;
                }
                if self.buffer.store_keyframe(generation, pts_ms, width, height, frame) {
                    if !self.pending_keyframes.contains(&pts_ms) {
                        self.pending_keyframes.push(pts_ms);
                    }
                    // Track keyframes progressively for A6 resume watermark.
                    if let Err(index) = self.keyframes_ms.binary_search(&pts_ms) {
                        self.keyframes_ms.insert(index, pts_ms);
                    }
                    self.dirty = true;
                }
            }
            GeneratedItem::KeyframesComplete { generation, keyframes_ms } => {
                if generation != self.buffer.generation() {
                    return;
                }
                self.keyframes_complete = true;
                // Merge with any previously scanned keyframes (A6 resume).
                self.keyframes_ms.extend(keyframes_ms);
                self.keyframes_ms.sort_unstable();
                self.keyframes_ms.dedup();
                let layout = match self.buffer.layout() {
                    Some(layout) => layout,
                    None => return,
                };
                self.block_map =
                    super::blocks::BlockMap::from_keyframes(&self.keyframes_ms, layout.duration_ms);
                // Persist meta+keyframes now (A6).
                self.persist_v2_meta();
                // Move to dense phase.
                if let Some(path) = self.path.clone() {
                    self.start_dense_phase(generation, &path, layout);
                } else {
                    self.phase = Phase::Done;
                }
            }
            GeneratedItem::DenseBatchDone { .. } => {
                // The batch outcome is judged in poll() from the slots it filled.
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

    /// Persist the slots stored since the last checkpoint, so a killed app
    /// resumes instead of decoding from zero.
    fn checkpoint(&mut self) {
        if self.pending_slots.is_empty() && self.pending_keyframes.is_empty() {
            return;
        }
        // v2 path: persist meta + frames atomically (resume-safe).
        if self.keyframes_complete || !self.block_map.is_empty() || self.phase != Phase::Idle {
            self.persist_v2_meta();
            return;
        }
        // Legacy fallback (should be rare; the v2 flow starts with keyframe scan).
        let Some(cache) = self.cache.as_mut() else {
            self.pending_slots.clear();
            self.pending_keyframes.clear();
            return;
        };
        let (Some(layout), Some(key), Some(thumb)) = (
            self.buffer.layout(),
            self.buffer.media_key(),
            self.buffer.frame_size(),
        ) else {
            return;
        };
        let slots = self.buffer.slots();
        let frames: Vec<(usize, &Frame)> = self
            .pending_slots
            .iter()
            .filter_map(|slot| slots.get(*slot)?.as_ref().map(|frame| (*slot, frame)))
            .collect();
        match cache.checkpoint(key, layout, thumb, &frames) {
            Ok(()) => {
                self.pending_slots.clear();
                self.pending_keyframes.clear();
                self.dirty = false;
            }
            Err(error) => {
                eprintln!("vidcraft: storyboard cache checkpoint failed: {error}");
                self.pending_slots.clear();
                self.pending_keyframes.clear();
            }
        }
    }

    /// Persist the active storyboard. In the v2 flow every frame was already
    /// checkpointed incrementally, so this only flushes the final meta.
    fn save_if_complete(&mut self) {
        if !self.dirty {
            return;
        }
        if self.keyframes_complete || !self.block_map.is_empty() || self.phase != Phase::Idle {
            self.persist_v2_meta();
            return;
        }
        let Some(cache) = self.cache.as_mut() else {
            return;
        };
        let Some(layout) = self.buffer.layout() else {
            return;
        };
        let Some(key) = self.buffer.media_key() else {
            return;
        };
        let Some(thumb) = self.buffer.frame_size() else {
            return;
        };
        if self.buffer.loaded() < layout.slot_count {
            return;
        }
        if let Err(error) = cache.store(key, layout, thumb, self.buffer.slots()) {
            eprintln!("vidcraft: storyboard cache write failed: {error}");
        } else {
            self.dirty = false;
        }
    }

    /// Hover lookup: exact dense slot from RAM, else the nearest available
    /// image (dense slot or keyframe) within the fallback cap. Never decodes,
    /// never reads the cache and never asks the generator for work (D5, I5).
    pub fn lookup(&mut self, ctx: &egui::Context, time_s: f64) -> Option<ThumbnailHit> {
        let layout = self.buffer.layout()?;
        if self.keyframe_only {
            // Nearest keyframe by PTS, always shown (this mode exists to keep
            // the keyframe grid); the hit time is the keyframe's own time, so
            // a click commits exactly the displayed image.
            let keyframes = self.buffer.keyframes();
            if keyframes.is_empty() {
                return None;
            }
            let target = (time_s.max(0.0) * 1000.0).round() as u64;
            let idx = match keyframes.binary_search_by_key(&target, |(pts, _)| *pts) {
                Ok(idx) => idx,
                Err(0) => 0,
                Err(idx) if idx >= keyframes.len() => keyframes.len() - 1,
                Err(idx) => {
                    let before = keyframes[idx - 1].0;
                    let after = keyframes[idx].0;
                    if target - before <= after - target { idx - 1 } else { idx }
                }
            };
            let pts_ms = keyframes[idx].0;
            let texture = self.texture_for_keyframe(ctx, pts_ms)?;
            return Some(ThumbnailHit {
                time: pts_ms as f64 / 1000.0,
                texture,
            });
        }
        let slot = layout.slot_for_time(time_s);
        if let Some(texture) = self.texture_for_slot(ctx, slot) {
            return Some(ThumbnailHit {
                time: layout.time_for_slot(slot),
                texture,
            });
        }
        let mut best: Option<(f64, TextureKey)> = None;
        for (i, frame) in self.buffer.slots().iter().enumerate() {
            if frame.is_none() {
                continue;
            }
            let t = layout.time_for_slot(i);
            let d = (t - time_s).abs();
            if !fallback_allowed(d) {
                continue;
            }
            match best {
                Some((bd, _)) if d >= bd => {}
                _ => best = Some((d, TextureKey::Slot(i))),
            }
        }
        for (pts_ms, _) in self.buffer.keyframes() {
            let t = *pts_ms as f64 / 1000.0;
            let d = (t - time_s).abs();
            if !fallback_allowed(d) {
                continue;
            }
            match best {
                Some((bd, _)) if d > bd => {}
                Some((bd, TextureKey::Slot(_))) if (d - bd).abs() < f64::EPSILON => {}
                _ => best = Some((d, TextureKey::Keyframe(*pts_ms))),
            }
        }
        let (_distance_s, key) = best?;
        let (time, texture) = match key {
            TextureKey::Slot(s) => (layout.time_for_slot(s), self.texture_for_slot(ctx, s)?),
            TextureKey::Keyframe(ms) => (ms as f64 / 1000.0, self.texture_for_keyframe(ctx, ms)?),
        };
        Some(ThumbnailHit { time, texture })
    }

    /// Drop the active storyboard without persisting it. Used when the media
    /// changes or the feature is turned off.
    pub fn reset(&mut self) {
        self.generator = None; // Drop cancels + joins the thread.
        self.pending_slots.clear();
        self.pending_keyframes.clear();
        self.buffer = StoryboardBuffer::new();
        self.textures.clear();
        self.texture_order.clear();
        self.keyframes_complete = false;
        self.dirty = false;
        self.path = None;
        self.keyframes_ms.clear();
        self.block_map = super::blocks::BlockMap::default();
        self.phase = Phase::Idle;
        self.dense_ranges.clear();
        self.dense_batch_index = 0;
        self.active_dense_batch.clear();
        self.dense_batch_failures = 0;
        while self.results.try_recv().is_ok() {}
    }

    /// Disable storyboard activity: cancel the generator and clear runtime
    /// state. Does not persist anything.
    pub fn disable(&mut self) {
        self.reset();
    }

    fn texture_for_slot(&mut self, ctx: &egui::Context, slot: usize) -> Option<TextureHandle> {
        let key = TextureKey::Slot(slot);
        if let Some(texture) = self.textures.get(&key) {
            let texture = texture.clone();
            self.touch(key);
            return Some(texture);
        }
        let data = &self.buffer.frame(slot)?.data;
        let (width, height, rgba) = jpeg_to_rgba(data)?;
        let image = egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba);
        let texture = ctx.load_texture(format!("storyboard-slot-{slot}"), image, egui::TextureOptions::LINEAR);
        self.insert_texture(key, texture.clone());
        Some(texture)
    }

    fn texture_for_keyframe(&mut self, ctx: &egui::Context, pts_ms: u64) -> Option<TextureHandle> {
        let key = TextureKey::Keyframe(pts_ms);
        if let Some(texture) = self.textures.get(&key) {
            let texture = texture.clone();
            self.touch(key);
            return Some(texture);
        }
        let (_, frame) = self.buffer.keyframes().binary_search_by_key(&pts_ms, |(p, _)| *p).ok().map(|i| &self.buffer.keyframes()[i])?;
        let (width, height, rgba) = jpeg_to_rgba(&frame.data)?;
        let image = egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba);
        let texture = ctx.load_texture(format!("storyboard-kf-{pts_ms}"), image, egui::TextureOptions::LINEAR);
        self.insert_texture(key, texture.clone());
        Some(texture)
    }

    fn insert_texture(&mut self, key: TextureKey, texture: TextureHandle) {
        self.textures.insert(key, texture);
        self.texture_order.push_back(key);
        while self.texture_order.len() > TEXTURE_WINDOW {
            if let Some(oldest) = self.texture_order.pop_front() {
                self.textures.remove(&oldest);
            }
        }
    }

    fn touch(&mut self, key: TextureKey) {
        if let Some(index) = self.texture_order.iter().position(|entry| *entry == key) {
            self.texture_order.remove(index);
        }
        self.texture_order.push_back(key);
    }

    pub fn loaded(&self) -> usize {
        self.buffer.loaded()
    }

    /// Identity of the media the current storyboard belongs to, if any.
    pub fn media_key(&self) -> Option<&str> {
        self.buffer.media_key()
    }
}

impl Drop for StoryboardService {
    fn drop(&mut self) {
        // Queued frames still belong to the storyboard: take them so the
        // latest progress is persisted on shutdown.
        self.drain_results(usize::MAX);
        self.checkpoint();
        self.save_if_complete();
    }
}

/// Decode a stored JPEG frame to RGBA for the GPU. Returns the frame size.
pub fn jpeg_to_rgba(data: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let mut decoder = zune_jpeg::JpegDecoder::new(std::io::Cursor::new(data));
    let rgb = decoder.decode().ok()?;
    let info = decoder.info()?;
    let (width, height) = (info.width as usize, info.height as usize);
    if width == 0 || height == 0 || rgb.len() != width * height * 3 {
        return None;
    }
    let mut rgba = Vec::with_capacity(width * height * 4);
    for pixel in rgb.as_chunks::<3>().0 {
        rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
    }
    Some((width, height, rgba))
}

/// Directories the legacy thumbnail pipeline could have created (exact
/// allowlist: nothing else is ever deleted).
pub fn legacy_cache_paths(
    xdg_cache: Option<&std::path::Path>,
    home: Option<&std::path::Path>,
    temp: &std::path::Path,
) -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    if let Some(dir) = xdg_cache {
        paths.push(dir.join("VidCraft").join("thumbnails"));
    }
    if let Some(dir) = home {
        paths.push(dir.join(".cache").join("VidCraft").join("thumbnails"));
    }
    paths.push(temp.join("VidCraft-thumbnails"));
    paths.dedup();
    paths
}

/// Delete the given legacy cache directories; returns those actually removed.
pub fn cleanup_paths(paths: &[std::path::PathBuf]) -> Vec<std::path::PathBuf> {
    let mut removed = Vec::new();
    for path in paths {
        if path.is_dir() && std::fs::remove_dir_all(path).is_ok() {
            removed.push(path.clone());
        }
    }
    removed
}

/// One-time removal of the legacy on-disk thumbnail cache at startup.
pub fn cleanup_legacy_cache() {
    let xdg = std::env::var_os("XDG_CACHE_HOME").map(std::path::PathBuf::from);
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let temp = std::env::temp_dir();
    let paths = legacy_cache_paths(xdg.as_deref(), home.as_deref(), &temp);
    let _ = cleanup_paths(&paths);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storyboard::generator::GeneratedFrame;

    /// 16x9 solid red JPEG (q5), generated once with ffmpeg.
    const TINY_JPEG: &[u8] = &[
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x02, 0x00, 0x00, 0x01,
        0x00, 0x01, 0x00, 0x00, 0xff, 0xfe, 0x00, 0x10, 0x4c, 0x61, 0x76, 0x63, 0x36, 0x33, 0x2e, 0x32,
        0x34, 0x2e, 0x31, 0x30, 0x30, 0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x08, 0x0a, 0x0a, 0x0b, 0x0a,
        0x0b, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x10, 0x0f, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10,
        0x10, 0x10, 0x10, 0x10, 0x12, 0x12, 0x12, 0x15, 0x15, 0x15, 0x12, 0x12, 0x12, 0x10, 0x10, 0x12,
        0x12, 0x14, 0x14, 0x15, 0x15, 0x17, 0x17, 0x17, 0x15, 0x15, 0x15, 0x15, 0x17, 0x17, 0x19, 0x19,
        0x19, 0x1e, 0x1e, 0x1c, 0x1c, 0x23, 0x23, 0x24, 0x2b, 0x2b, 0x33, 0xff, 0xc4, 0x00, 0x4c, 0x00,
        0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x06, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x06, 0x07, 0x10, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x11, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x09,
        0x00, 0x10, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x00, 0x03, 0x11, 0x00, 0xff, 0xda, 0x00, 0x0c,
        0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00, 0x8b, 0x00, 0x4d, 0x7f, 0x7f, 0xff,
        0xd9,
    ];

    fn ctx() -> egui::Context {
        egui::Context::default()
    }

    fn frame() -> Frame {
        Frame {
            data: TINY_JPEG.to_vec(),
        }
    }

    fn generated(generation: Generation, slot: usize) -> GeneratedItem {
        GeneratedItem::DenseFrame(GeneratedFrame {
            generation,
            slot,
            width: 16,
            height: 9,
            frame: frame(),
        })
    }

    fn keyframe(generation: Generation, pts_ms: u64) -> GeneratedItem {
        GeneratedItem::Keyframe {
            generation,
            pts_ms,
            width: 16,
            height: 9,
            frame: frame(),
        }
    }

    #[test]
    fn frames_are_bounded_and_generation_guarded() {
        let layout = Layout::for_duration(60_000);
        let mut buffer = StoryboardBuffer::new();
        buffer.reset("file".to_string(), layout, Generation(2));
        assert!(buffer.store(Generation(2), 0, 16, 9, frame()));
        assert_eq!(buffer.loaded(), 1);
        assert!(buffer.frame(0).is_some());
        // Old generation and out-of-range are rejected.
        assert!(!buffer.store(Generation(1), 1, 16, 9, frame()));
        assert!(!buffer.store(Generation(2), layout.slot_count, 16, 9, frame()));
        assert_eq!(buffer.loaded(), 1);
        // A new media drops everything.
        buffer.reset("other".to_string(), layout, Generation(3));
        assert_eq!(buffer.loaded(), 0);
        assert!(buffer.frame(0).is_none());
    }

    #[test]
    fn media_key_identifies_the_active_storyboard() {
        let layout = Layout::for_duration(10_000);
        let mut service = StoryboardService::new();
        assert_eq!(service.media_key(), None);
        service.buffer.reset("file".to_string(), layout, Generation(1));
        assert_eq!(service.media_key(), Some("file"));
        // Closing the media forgets the identity (a later open regenerates).
        service.reset();
        assert_eq!(service.media_key(), None);
    }

    #[test]
    fn lookup_is_a_ram_slot_with_an_on_demand_texture() {
        let ctx = ctx();
        let layout = Layout::for_duration(10_000);
        let mut service = StoryboardService::new();
        service.buffer.reset("file".to_string(), layout, Generation(1));
        // Nothing loaded -> no hit and no texture.
        assert!(service.lookup(&ctx, 1.0).is_none());
        service.buffer.store(Generation(1), 3, 16, 9, frame());
        let hit = service.lookup(&ctx, layout.time_for_slot(3)).unwrap();
        assert_eq!(hit.time, layout.time_for_slot(3));
        // The second lookup reuses the uploaded texture.
        let again = service.lookup(&ctx, layout.time_for_slot(3)).unwrap();
        assert_eq!(hit.texture.id(), again.texture.id());
    }

    #[test]
    fn lookup_falls_back_to_nearest_within_cap_and_none_outside() {
        let ctx = ctx();
        let layout = Layout::for_duration(120_000);
        let mut service = StoryboardService::new();
        service.buffer.reset("file".to_string(), layout, Generation(1));
        // Dense slot at 0s.
        service.buffer.store(Generation(1), 0, 16, 9, frame());
        // Keyframe at 20s.
        service.buffer.store_keyframe(Generation(1), 20_000, 16, 9, frame());
        // Cursor at 8s: nearest is slot 0 (8s away) -> allowed (<=10s)
        let hit = service.lookup(&ctx, 8.0).unwrap();
        assert_eq!(hit.time, layout.time_for_slot(0));
        // Cursor at 25s: nearest is keyframe at 20s (5s away) -> keyframe time
        let hit = service.lookup(&ctx, 25.0).unwrap();
        assert_eq!(hit.time, 20.0);
        // Cursor at 40s: nearest is keyframe at 20s (20s away) -> outside cap, none
        assert!(service.lookup(&ctx, 40.0).is_none());
    }

    #[test]
    fn disable_clears_runtime_state_without_writing_cache() {
        let ctx = ctx();
        let layout = Layout::for_duration(10_000);
        let mut service = StoryboardService::new();
        service.buffer.reset("file".to_string(), layout, Generation(1));
        service.buffer.store(Generation(1), 0, 16, 9, frame());
        service.pending_slots.push(0);
        service.dirty = true;
        let _ = service.lookup(&ctx, 0.0);
        service.disable();
        assert_eq!(service.loaded(), 0);
        assert_eq!(service.media_key(), None);
        assert!(service.textures.is_empty());
        assert!(service.pending_slots.is_empty());
        assert!(service.generator.is_none());
    }

    #[test]
    fn only_a_texture_window_is_kept_on_the_gpu() {
        let ctx = ctx();
        let layout = Layout::for_duration(120_000);
        let mut service = StoryboardService::new();
        service.buffer.reset("file".to_string(), layout, Generation(1));
        for slot in 0..(TEXTURE_WINDOW + 20).min(layout.slot_count) {
            service.buffer.store(Generation(1), slot, 16, 9, frame());
        }
        for slot in 0..(TEXTURE_WINDOW + 20).min(layout.slot_count) {
            assert!(service.lookup(&ctx, layout.time_for_slot(slot)).is_some());
        }
        assert!(service.textures.len() <= TEXTURE_WINDOW);
        // Frames themselves are never evicted (no RAM budget).
        assert_eq!(service.loaded(), (TEXTURE_WINDOW + 20).min(layout.slot_count));
    }

    #[test]
    fn poll_stores_frames_with_a_budget_and_ignores_stale_generations() {
        let layout = Layout::for_duration(10_000);
        let mut service = StoryboardService::new();
        service.buffer.reset("file".to_string(), layout, Generation(2));
        for slot in 0..4 {
            let _ = service.result_tx.send(generated(Generation(2), slot));
        }
        let _ = service.result_tx.send(generated(Generation(1), 9));
        service.poll();
        assert_eq!(service.loaded(), 4);
        // The stale generation never lands.
        assert_eq!(service.loaded(), 4);
    }


    #[test]
    fn legacy_complete_cache_is_treated_as_stale_and_regenerated() {
        // Plan storyboard-gop-blocks-keyframes (D1/D8/A6): old full-cache entries
        // without storyboard_meta are stale and replaced.
        let dir = std::env::temp_dir().join(format!(
            "vidcraft-storyboard-service-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("storyboard.db");
        let layout = Layout::for_media(60_000, Some(30.0));
        let frames: Vec<Option<Frame>> = (0..layout.slot_count)
            .map(|_| Some(Frame { data: TINY_JPEG.to_vec() }))
            .collect();
        let mut cache = StoryboardCache::open(&path, 1 << 20).unwrap();
        cache
            .store("0123456789abcdef", layout, (16, 9), &frames)
            .unwrap();

        let mut service = StoryboardService::new();
        service.set_cache(Some(cache));
        service.set_media("/media/movie.mkv", "0123456789abcdef", 60_000, Some(30.0));
        // Legacy entry is not restored as v2; generation is started (old generator path for now).
        assert_eq!(service.loaded(), 0);
        assert!(service.generator.is_some(), "stale legacy cache must trigger regeneration");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_threads_are_clamped_to_the_supported_range() {
        let mut service = StoryboardService::new();
        assert_eq!(service.threads, 1);
        service.set_threads(0);
        assert_eq!(service.threads, 1);
        service.set_threads(4);
        assert_eq!(service.threads, 4);
        service.set_threads(999);
        assert_eq!(service.threads, MAX_DECODE_THREADS);
    }

    #[test]
    fn jpeg_frames_decode_to_rgba() {
        let (width, height, rgba) = jpeg_to_rgba(TINY_JPEG).unwrap();
        assert_eq!((width, height), (16, 9));
        assert_eq!(rgba.len(), 16 * 9 * 4);
        // The sample is solid red.
        assert!(rgba[0] > 200 && rgba[1] < 60 && rgba[2] < 60, "{rgba:?}");
        assert_eq!(jpeg_to_rgba(&[1, 2, 3]), None);
    }

    #[test]
    fn legacy_cache_cleanup_is_an_exact_allowlist() {
        let root = std::env::temp_dir()
            .join(format!("vidcraft-legacy-cleanup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let xdg = root.join("xdg");
        let home = root.join("home");
        let temp = root.join("tmp");
        let legacy = xdg.join("VidCraft").join("thumbnails");
        std::fs::create_dir_all(&legacy).unwrap();
        // A sibling VidCraft directory that is NOT the thumbnail cache.
        let unrelated = xdg.join("VidCraft").join("keep-me");
        std::fs::create_dir_all(&unrelated).unwrap();

        let paths = legacy_cache_paths(Some(&xdg), Some(&home), &temp);
        assert_eq!(paths.len(), 3, "xdg + home + temp candidates");
        let removed = cleanup_paths(&paths);
        assert_eq!(removed, vec![legacy.clone()]);
        assert!(!legacy.exists());
        assert!(unrelated.exists(), "unrelated user files are never removed");
        let _ = std::fs::remove_dir_all(&root);
    }
    /// Phase 4 measurement: full pipeline (phase A then phase B), spawn
    /// count, timings, cache size and hover coverage for one media.
    fn measure_pipeline(label: &str, path: &str, duration_ms: u64, source_fps: f64) {
        if !std::path::Path::new(path).exists() {
            eprintln!("skipping {label}: missing media {path}");
            return;
        }
        if std::process::Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("skipping {label}: ffmpeg missing");
            return;
        }
        let layout = Layout::for_media(duration_ms, Some(source_fps));
        let dir = std::env::temp_dir().join(format!(
            "vidcraft-phase4-{}-{}",
            std::process::id(),
            label
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("cache.db");
        let mut service = StoryboardService::new();
        service.set_cache(StoryboardCache::open(&cache_path, 2 * 1024 * 1024 * 1024).ok());
        service.set_threads(1);
        DENSE_SPAWNS.store(0, std::sync::atomic::Ordering::Relaxed);
        let start = std::time::Instant::now();
        service.set_media(path, "0123456789abcdef", duration_ms, Some(source_fps));
        let mut phase_a_done: Option<std::time::Duration> = None;
        let deadline = start + std::time::Duration::from_secs(600);
        while std::time::Instant::now() < deadline {
            service.poll();
            if phase_a_done.is_none() && service.keyframes_complete {
                phase_a_done = Some(start.elapsed());
            }
            if service.phase == Phase::Done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        service.poll();
        let total = start.elapsed();
        let phase_a = phase_a_done.expect("phase A completed");
        let phase_b = total.saturating_sub(phase_a);
        let dense_ranges = service.dense_ranges.len();
        let batches = crate::storyboard::policy::chunk_ranges(
            &service.dense_ranges,
            crate::storyboard::policy::MAX_RANGES_PER_CHILD,
        )
        .len();
        let spawns = DENSE_SPAWNS.load(std::sync::atomic::Ordering::Relaxed);
        let dense_present = service.buffer.slots().iter().filter(|slot| slot.is_some()).count();
        let keyframe_count = service.buffer.keyframes().len();
        // Hover coverage: a slot has an image when its dense frame is present,
        // or a keyframe is within the fallback cap.
        let mut no_image = 0usize;
        let mut fallback_distances: Vec<f64> = Vec::new();
        for slot in 0..layout.slot_count {
            let t = layout.time_for_slot(slot);
            if service.buffer.frame(slot).is_some() {
                fallback_distances.push(0.0);
                continue;
            }
            let nearest_kf = service
                .buffer
                .keyframes()
                .iter()
                .map(|(pts, _)| (*pts as f64 / 1000.0 - t).abs())
                .fold(f64::INFINITY, f64::min);
            if nearest_kf <= crate::storyboard::policy::MAX_FALLBACK_S {
                fallback_distances.push(nearest_kf);
            } else {
                no_image += 1;
            }
        }
        fallback_distances.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let pct = |p: f64| -> f64 {
            if fallback_distances.is_empty() { return 0.0; }
            let idx = ((p / 100.0) * (fallback_distances.len() - 1) as f64).round() as usize;
            fallback_distances[idx]
        };
        let cache_bytes = std::fs::metadata(&cache_path).map(|m| m.len()).unwrap_or(0);
        let hours = duration_ms as f64 / 3_600_000.0;
        eprintln!(
            "PHASE4[{label}] layout fps={} slots={} duration_ms={duration_ms} src_fps={source_fps:.3}",
            layout.fps, layout.slot_count
        );
        eprintln!(
            "PHASE4[{label}] phaseA={:?} keyframes={} phaseB={:?} total={:?}",
            phase_a, keyframe_count, phase_b, total
        );
        eprintln!(
            "PHASE4[{label}] dense ranges={dense_ranges} batches={batches} spawns={spawns} slots_present={dense_present}/{}",
            layout.slot_count
        );
        eprintln!(
            "PHASE4[{label}] cache {:.2} MB = {:.2} MB/hour",
            cache_bytes as f64 / (1024.0 * 1024.0),
            (cache_bytes as f64 / (1024.0 * 1024.0)) / hours
        );
        eprintln!(
            "PHASE4[{label}] hover no_image={} ({:.2}%) fallback(no dense) p50={:.3}s p95={:.3}s max={:.3}s",
            no_image,
            100.0 * no_image as f64 / layout.slot_count as f64,
            pct(50.0),
            pct(95.0),
            pct(100.0)
        );
        assert!(service.keyframes_complete, "{label}: phase A must complete");
        assert_eq!(service.phase, Phase::Done, "{label}: phase B must complete");
        assert!(!service.block_map.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 4 deep check: after the pipeline completes, sweep every slot
    /// time through `lookup` and verify each hit is the exact slot image and
    /// strictly monotonic. Also checks that stored JPEGs are not duplicates.
    #[test]
    #[ignore] // real media
    fn keyframe_only_pipeline_runs_no_dense_child_on_real_media() {
        let path = "/tmp/opencode/vc/2997_30s.mp4";
        if !std::path::Path::new(path).exists() {
            eprintln!("skipping: missing probe media {path}");
            return;
        }
        let duration_ms = 30_000u64;
        let dir = std::env::temp_dir().join(format!("vidcraft-kfonly-real-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let mut service = StoryboardService::new();
        service.set_cache(StoryboardCache::open(&dir.join("cache.db"), 1024 * 1024).ok());
        service.set_threads(1);
        service.set_keyframe_only(true);
        DENSE_SPAWNS.store(0, std::sync::atomic::Ordering::Relaxed);
        let start = std::time::Instant::now();
        service.set_media(path, "0123456789abcdef", duration_ms, Some(30_000.0 / 1_001.0));
        let deadline = start + std::time::Duration::from_secs(120);
        while std::time::Instant::now() < deadline {
            service.poll();
            if service.phase == Phase::Done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        service.poll();
        assert_eq!(service.phase, Phase::Done, "keyframe-only pipeline must finish");
        assert!(service.keyframes_complete);
        assert_eq!(DENSE_SPAWNS.load(std::sync::atomic::Ordering::Relaxed), 0, "no dense child in keyframe-only mode");
        assert!(service.dense_ranges.is_empty());
        assert!(service.buffer.loaded_keyframes() > 0);
        assert_eq!(service.loaded(), 0, "no dense frames decoded");
        // Every hover hit is a keyframe time and the nearest one.
        let ctx = ctx();
        for time_s in [1.0f64, 7.3, 15.0, 22.2, 29.5] {
            if let Some(hit) = service.lookup(&ctx, time_s) {
                let nearest = service
                    .buffer
                    .keyframes()
                    .iter()
                    .map(|(pts, _)| *pts)
                    .min_by_key(|pts| pts.abs_diff((time_s * 1000.0).round() as u64))
                    .unwrap();
                assert!((hit.time - nearest as f64 / 1000.0).abs() < 1e-9, "not the nearest keyframe: {time_s} -> {}", hit.time);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore] // real media, long
    fn phase4_lookup_sweep_matches_every_slot() {
        let path = "/home/keworld/Videos/Hotel_California_Keworld.mp4";
        if !std::path::Path::new(path).exists() {
            eprintln!("skipping: missing sample media {path}");
            return;
        }
        let duration_ms = 434_800u64;
        let layout = Layout::for_media(duration_ms, Some(30.0));
        // Persistent cache so repeat runs skip phase A.
        let dir = std::env::temp_dir().join("vidcraft-sweep-reuse");
        std::fs::create_dir_all(&dir).expect("dir");
        let cache_path = dir.join("lookup-cache.db");
        let mut service = StoryboardService::new();
        service.set_cache(StoryboardCache::open(&cache_path, 2 * 1024 * 1024 * 1024).ok());
        service.set_threads(1);
        let start = std::time::Instant::now();
        service.set_media(path, "0123456789abcdef", duration_ms, Some(30.0));
        let deadline = start + std::time::Duration::from_secs(600);
        while std::time::Instant::now() < deadline {
            service.poll();
            if service.phase == Phase::Done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        service.poll();
        assert_eq!(service.phase, Phase::Done, "pipeline must complete");
        eprintln!("SWEEP pipeline done in {:?}", start.elapsed());

        let ctx = ctx();
        let mut previous: Option<f64> = None;
        let mut non_monotonic = 0usize;
        let mut repeated = 0usize;
        let mut missing = 0usize;
        let mut inexact = 0usize;
        let mut missing_ram: Vec<usize> = Vec::new();
        let mut decode_fail: Vec<usize> = Vec::new();
        for slot in 0..layout.slot_count {
            // Sample mid-slot: exact slot boundaries are subject to f64 floor
            // rounding and are not what the cursor produces in practice.
            let t = (slot as f64 + 0.5) / layout.fps as f64;
            let expected = layout.time_for_slot(slot);
            let hit = service.lookup(&ctx, t);
            let Some(hit) = hit else {
                missing += 1;
                continue;
            };
            if (hit.time - expected).abs() > 1e-6 {
                inexact += 1;
                if service.buffer.frame(slot).is_none() {
                    missing_ram.push(slot);
                } else {
                    if decode_fail.len() < 4 {
                        let data = &service.buffer.frame(slot).unwrap().data;
                        let mut decoder = zune_jpeg::JpegDecoder::new(std::io::Cursor::new(data));
                        let result = decoder.decode();
                        let info = decoder.info().map(|i| (i.width, i.height));
                        eprintln!(
                            "SWEEP RAM slot {slot}: len={} decode={:?} info={:?}",
                            data.len(),
                            result.as_ref().map(|r| r.len()).map_err(|e| e.to_string()),
                            info
                        );
                    }
                    decode_fail.push(slot);
                }
            }
            if let Some(prev) = previous {
                if hit.time < prev - 1e-6 {
                    non_monotonic += 1;
                }
                if (hit.time - prev).abs() < 1e-9 {
                    repeated += 1;
                }
            }
            previous = Some(hit.time);
        }
        eprintln!("SWEEP missing_ram ({}): {:?}", missing_ram.len(), &missing_ram[..missing_ram.len().min(60)]);
        eprintln!("SWEEP decode_fail ({}): {:?}", decode_fail.len(), &decode_fail[..decode_fail.len().min(60)]);
        if !missing_ram.is_empty() {
            let mods: Vec<usize> = missing_ram.iter().map(|s| s % layout.fps as usize).collect();
            eprintln!("SWEEP missing_ram slot%fps: {:?}", &mods[..mods.len().min(60)]);
        }
        // Distinct JPEG payloads: a repeated image would share bytes.
        let dense_hashes: std::collections::HashSet<u64> = service
            .buffer
            .slots()
            .iter()
            .flatten()
            .map(|frame| {
                use std::hash::{Hash, Hasher};
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                frame.data.hash(&mut hasher);
                hasher.finish()
            })
            .collect();
        let kf_hashes: std::collections::HashSet<u64> = service
            .buffer
            .keyframes()
            .iter()
            .map(|(_, frame)| {
                use std::hash::{Hash, Hasher};
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                frame.data.hash(&mut hasher);
                hasher.finish()
            })
            .collect();
        eprintln!(
            "SWEEP slots={} missing={missing} inexact={inexact} non_monotonic={non_monotonic} repeated={repeated}",
            layout.slot_count
        );
        eprintln!(
            "SWEEP distinct: dense={}/{} keyframes={}/{}",
            dense_hashes.len(),
            service.buffer.loaded(),
            kf_hashes.len(),
            service.buffer.keyframes().len()
        );
        // Duplicate structure: are equal images neighbours (mapping shift) or scattered?
        let mut run_lengths: std::collections::BTreeMap<usize, usize> = std::collections::BTreeMap::new();
        let mut run = 1usize;
        let mut first_runs: Vec<(usize, usize)> = Vec::new();
        let mut previous_hash: Option<u64> = None;
        for (slot, frame) in service.buffer.slots().iter().enumerate() {
            let Some(frame) = frame else { continue };
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            frame.data.hash(&mut hasher);
            let hash = hasher.finish();
            if let Some(prev) = previous_hash {
                if prev == hash {
                    run += 1;
                } else {
                    if run > 1 {
                        *run_lengths.entry(run).or_default() += 1;
                        if first_runs.len() < 10 { first_runs.push((slot - run, run)); }
                    }
                    run = 1;
                }
            }
            previous_hash = Some(hash);
        }
        if run > 1 {
            *run_lengths.entry(run).or_default() += 1;
        }
        eprintln!("SWEEP duplicate runs (len -> count): {run_lengths:?} first: {first_runs:?}");
        assert_eq!(missing, 0, "every slot must have an image after completion");
        assert_eq!(inexact, 0, "every hit must be the exact slot time");
        assert_eq!(non_monotonic, 0, "sweep must be monotonic");
        let _ = dir;
    }

    #[test]
    #[ignore] // real media, long
    fn phase4_measure_short_gop_sample() {
        measure_pipeline(
            "short-gop",
            "/home/keworld/Videos/Hotel_California_Keworld.mp4",
            434_800,
            30.0,
        );
    }

    #[test]
    #[ignore] // real media, long
    fn phase4_measure_long_gop_30fps() {
        measure_pipeline("gop20s-30fps", "/tmp/opencode/vc/gop_long_30fps.mp4", 120_000, 30.0);
    }

    #[test]
    #[ignore] // real media, long
    fn phase4_measure_long_gop_23976() {
        measure_pipeline("gop25s-23976", "/tmp/opencode/vc/gop_long_23976.mp4", 119_995, 24_000.0 / 1_001.0);
    }

    #[test]
    fn keyframe_scan_completion_builds_blocks_and_persists_v2_meta() {
        let layout = Layout { fps: 1, slot_count: 10, duration_ms: 10_000 };
        let dir = std::env::temp_dir().join(format!("vidcraft-storyboard-v2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("cache.db");
        let mut service = StoryboardService::new();
        service.set_cache(StoryboardCache::open(&cache_path, 1024 * 1024).ok());
        service.buffer.reset("0123456789abcdef".to_string(), layout, Generation(1));
        service.next_generation = 1;
        service.phase = Phase::KeyframeScan;
        service.path = Some("/tmp/in.mp4".to_string());
        service.keyframes_complete = false;

        service.store_generated(keyframe(Generation(1), 0));
        service.store_generated(keyframe(Generation(1), 5_000));
        service.store_generated(GeneratedItem::KeyframesComplete {
            generation: Generation(1),
            keyframes_ms: vec![0, 5_000],
        });

        assert!(service.keyframes_complete);
        assert_eq!(service.phase, Phase::DenseFill);
        assert!(!service.block_map.is_empty());
        let dense_count = service.block_map.blocks().iter().filter(|b| b.dense).count();
        assert!(dense_count >= 1);

        let mut cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache reopen");
        let cached = cache.load_v2("0123456789abcdef", layout).expect("v2 present");
        assert!(cached.meta.keyframes_complete);
        assert_eq!(cached.meta.keyframes, vec![0, 5_000]);
        assert_eq!(cached.meta.blocks.len(), service.block_map.blocks().len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resumed_keyframe_scan_merges_and_persists_watermark() {
        let layout = Layout { fps: 1, slot_count: 20, duration_ms: 20_000 };
        let dir = std::env::temp_dir().join(format!("vidcraft-storyboard-v2-resume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("cache.db");
        let mut service = StoryboardService::new();
        service.set_cache(StoryboardCache::open(&cache_path, 1024 * 1024).ok());
        service.buffer.reset("0011223344556677".to_string(), layout, Generation(1));
        service.next_generation = 1;
        service.phase = Phase::KeyframeScan;
        service.path = Some("/tmp/in.mp4".to_string());
        service.keyframes_complete = false;
        service.keyframes_ms = vec![0, 5_000];
        service.pending_keyframes = vec![0, 5_000];
        service.dirty = true;
        service.buffer.store_keyframe(Generation(1), 0, 16, 9, frame());
        service.buffer.store_keyframe(Generation(1), 5_000, 16, 9, frame());

        // Resume completion merges newly discovered keyframes.
        service.store_generated(GeneratedItem::KeyframesComplete {
            generation: Generation(1),
            keyframes_ms: vec![5_000, 15_000],
        });

        assert!(service.keyframes_complete);
        assert_eq!(service.keyframes_ms, vec![0, 5_000, 15_000]);
        assert_eq!(service.keyframe_resume_start_ms(), Some(15_000));

        let mut cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache reopen");
        let cached = cache.load_v2("0011223344556677", layout).expect("v2 present");
        assert!(cached.meta.keyframes_complete);
        assert_eq!(cached.meta.keyframes, vec![0, 5_000, 15_000]);
        assert_eq!(cached.meta.keyframes_scanned_to_ms, layout.duration_ms);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn incomplete_scan_persists_only_closed_blocks_and_watermark() {
        let layout = Layout { fps: 1, slot_count: 60, duration_ms: 60_000 };
        let dir = std::env::temp_dir().join(format!("vidcraft-storyboard-v2-partial-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("cache.db");
        let mut service = StoryboardService::new();
        service.set_cache(StoryboardCache::open(&cache_path, 1024 * 1024).ok());
        service.buffer.reset("8899aabbccddeeff".to_string(), layout, Generation(1));
        service.next_generation = 1;
        service.phase = Phase::KeyframeScan;
        service.path = Some("/tmp/in.mp4".to_string());
        service.keyframes_complete = false;
        // keyframes every 5s: closed blocks should be 0-10,10-20,... but tail (open) must not persist
        service.keyframes_ms = vec![0, 5_000, 10_000, 15_000, 20_000, 25_000];
        for &pts in &service.keyframes_ms {
            service.buffer.store_keyframe(Generation(1), pts, 16, 9, frame());
        }
        service.dirty = true;
        service.persist_v2_meta();

        let mut cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache reopen");
        let cached = cache.load_v2("8899aabbccddeeff", layout).expect("v2 present");
        assert!(!cached.meta.keyframes_complete);
        assert_eq!(cached.meta.keyframes_scanned_to_ms, 25_000);
        // only closed blocks; last open block starting at 20s must not be persisted
        assert!(cached.meta.blocks.iter().all(|(_s,e,_)| *e <= 25_000));
        assert!(cached.meta.blocks.iter().all(|(s,e,_)| *e > *s));
        assert!(!cached.meta.blocks.is_empty());
        assert!(cached.meta.blocks.iter().all(|(_,e,_)| *e != 60_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keyframe_only_mode_skips_dense_phase_and_caches_every_keyframe() {
        let layout = Layout { fps: 1, slot_count: 20, duration_ms: 20_000 };
        let dir = std::env::temp_dir().join(format!("vidcraft-storyboard-kfonly-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("cache.db");
        let mut service = StoryboardService::new();
        service.set_cache(StoryboardCache::open(&cache_path, 1024 * 1024).ok());
        service.set_keyframe_only(true);
        assert!(service.keyframe_only());
        service.buffer.reset("0102030405060708".to_string(), layout, Generation(1));
        service.next_generation = 1;
        service.phase = Phase::KeyframeScan;
        service.path = Some("/tmp/in.mp4".to_string());

        service.store_generated(keyframe(Generation(1), 0));
        service.store_generated(keyframe(Generation(1), 10_000));
        service.store_generated(GeneratedItem::KeyframesComplete {
            generation: Generation(1),
            keyframes_ms: vec![0, 10_000],
        });

        // No dense child, no dense ranges: phase B never starts.
        assert_eq!(service.phase, Phase::Done);
        assert!(service.generator.is_none());
        assert!(service.dense_ranges.is_empty());

        // Every keyframe is cached, including the one in the dense block.
        let mut cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache reopen");
        let cached = cache.load_v2("0102030405060708", layout).expect("v2 present");
        let pts: Vec<u64> = cached.keyframes.iter().map(|(pts, _)| *pts).collect();
        assert_eq!(pts, vec![0, 10_000]);
        assert!(cached.dense_frames.iter().all(Option::is_none));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keyframe_only_lookup_shows_nearest_keyframe() {
        let layout = Layout { fps: 10, slot_count: 300, duration_ms: 30_000 };
        let mut service = StoryboardService::new();
        service.set_keyframe_only(true);
        service.buffer.reset("1111222233334444".to_string(), layout, Generation(1));
        for pts in [0u64, 10_000, 20_000] {
            service.buffer.store_keyframe(Generation(1), pts, 16, 9, frame());
        }
        // A dense slot is present but ignored in keyframe-only mode.
        service.buffer.store(Generation(1), 125, 16, 9, frame());

        let ctx = ctx();
        let hit = service.lookup(&ctx, 12.0).expect("nearest keyframe");
        assert_eq!(hit.time, 10.0);
        let hit = service.lookup(&ctx, 14.9).expect("still nearest keyframe");
        assert_eq!(hit.time, 10.0);
        let hit = service.lookup(&ctx, 15.1).expect("next keyframe");
        assert_eq!(hit.time, 20.0);
        // No cap in this mode: far from any keyframe still shows the nearest.
        let hit = service.lookup(&ctx, 29.9).expect("nearest keyframe at the end");
        assert_eq!(hit.time, 20.0);
        let hit = service.lookup(&ctx, 0.1).expect("nearest keyframe at the start");
        assert_eq!(hit.time, 0.0);
    }

    #[test]
    fn dense_phase_fills_sparse_blocks_in_ram_but_not_in_cache() {
        // D10/D11: RAM holds every slot; cache keeps only dense blocks.
        let layout = Layout { fps: 1, slot_count: 20, duration_ms: 20_000 };
        let dir = std::env::temp_dir().join(format!("vidcraft-storyboard-v2-ramhub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("cache.db");
        let mut service = StoryboardService::new();
        service.set_cache(StoryboardCache::open(&cache_path, 1024 * 1024).ok());
        service.buffer.reset("aabbccddeeff0011".to_string(), layout, Generation(1));
        service.next_generation = 1;
        service.phase = Phase::KeyframeScan;
        service.path = Some("/tmp/in.mp4".to_string());

        service.store_generated(keyframe(Generation(1), 0));
        service.store_generated(keyframe(Generation(1), 10_000));
        service.store_generated(keyframe(Generation(1), 20_000));
        service.store_generated(GeneratedItem::KeyframesComplete {
            generation: Generation(1),
            keyframes_ms: vec![0, 10_000, 20_000],
        });

        // Two blocks: 0-10 s dense, 10-20 s sparse. Phase B must cover both.
        assert_eq!(service.phase, Phase::DenseFill);
        let covered: usize = service.dense_ranges.iter().map(|r| r.len_slots()).sum();
        assert_eq!(covered, layout.slot_count, "phase B must cover every slot: {:?}", service.dense_ranges);

        // A decoded frame in the sparse block lives in RAM...
        service.store_generated(generated(Generation(1), 15));
        assert!(service.buffer.frame(15).is_some(), "sparse block frame must be in RAM");
        // ...but is not written to cache.
        service.persist_v2_meta();
        let mut cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache reopen");
        let cached = cache.load_v2("aabbccddeeff0011", layout).expect("v2 present");
        assert!(cached.dense_frames[15].is_none(), "sparse block must not be cached as dense");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dense_phase_skips_when_no_dense_ranges_missing() {
        // A3: no dense work when nothing dense is missing (all dense slots already present).
        let layout = Layout { fps: 1, slot_count: 10, duration_ms: 10_000 };
        let dir = std::env::temp_dir().join(format!("vidcraft-storyboard-v2-nodense-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("cache.db");
        let mut service = StoryboardService::new();
        service.set_cache(StoryboardCache::open(&cache_path, 1024 * 1024).ok());
        service.buffer.reset("fedcba9876543210".to_string(), layout, Generation(1));
        service.next_generation = 1;
        service.phase = Phase::KeyframeScan;
        service.path = Some("/tmp/in.mp4".to_string());

        // Pre-fill all slots so dense phase has no missing ranges.
        for slot in 0..layout.slot_count {
            service.buffer.store(Generation(1), slot, 16, 9, frame());
        }

        service.store_generated(keyframe(Generation(1), 0));
        service.store_generated(keyframe(Generation(1), 5_000));
        service.store_generated(GeneratedItem::KeyframesComplete {
            generation: Generation(1),
            keyframes_ms: vec![0, 5_000],
        });

        assert!(service.keyframes_complete);
        assert_eq!(service.phase, Phase::Done);
        assert!(service.generator.is_none());
        assert!(service.dense_ranges.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

}
