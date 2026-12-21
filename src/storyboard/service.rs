//! UI-side storyboard service: owns the keyframe grid in RAM, the scan child,
//! the results and the small GPU texture window.
//!
//! Flow: `cache -> RAM -> GUI` and `scanner -> RAM`. The GUI never reads the
//! cache, and the service never decodes dense slots: every image shown is a
//! keyframe JPEG with its own PTS.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, Receiver, Sender};

use egui::TextureHandle;

use super::cache::{StoredMeta, StoryboardCache};
use super::generator::{Frame, GeneratedItem, KeyframeScanner, MAX_DECODE_THREADS};
use super::map::Layout;

/// How many scan results are consumed per poll (the UI never stalls on a
/// burst).
const RESULT_BUDGET: usize = 64;
/// Checkpoint after this many new keyframes (resume safety).
const CHECKPOINT_FRAMES: usize = 64;
/// GPU textures kept alive (LRU). The JPEG bytes stay in RAM; only the
/// uploaded textures are bounded.
const TEXTURE_WINDOW: usize = 128;

/// Identifies one storyboard generation; stale results are ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Generation(pub u64);

/// RAM hub of one media: the keyframe grid sorted by PTS.
struct StoryboardBuffer {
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
    fn new() -> Self {
        Self::default()
    }

    /// Start a new media/generation, dropping every frame.
    fn reset(&mut self, media_key: String, layout: Layout, generation: Generation) {
        self.media_key = Some(media_key);
        self.layout = Some(layout);
        self.generation = generation;
        self.frame_size = None;
        self.keyframes.clear();
    }

    fn generation(&self) -> Generation {
        self.generation
    }

    fn media_key(&self) -> Option<&str> {
        self.media_key.as_deref()
    }

    fn layout(&self) -> Option<Layout> {
        self.layout
    }

    /// Frame pixel size of this media (all its frames share it).
    fn frame_size(&self) -> Option<(usize, usize)> {
        self.frame_size
    }

    /// Store one keyframe JPEG (PTS ms). Sorted and unique by PTS; `false`
    /// when the generation is stale or the PTS already exists.
    fn store_keyframe(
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

    fn keyframes(&self) -> &[(u64, Frame)] {
        &self.keyframes
    }

    fn loaded_keyframes(&self) -> usize {
        self.keyframes.len()
    }

    fn frame_at(&self, pts_ms: u64) -> Option<&Frame> {
        let index = self
            .keyframes
            .binary_search_by_key(&pts_ms, |(pts, _)| *pts)
            .ok()?;
        Some(&self.keyframes[index].1)
    }

    fn last_pts(&self) -> Option<u64> {
        self.keyframes.last().map(|(pts, _)| *pts)
    }

    /// Keyframe PTS nearest to `time_ms` (tie prefers the earlier one).
    fn nearest_keyframe(&self, time_ms: u64) -> Option<u64> {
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

/// One hover hit: the exact time of the shown keyframe and its texture.
#[derive(Clone)]
pub struct ThumbnailHit {
    pub time: f64,
    pub texture: TextureHandle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum TextureKey {
    Keyframe(u64),
}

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
    textures: HashMap<TextureKey, TextureHandle>,
    texture_order: VecDeque<TextureKey>,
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
            textures: HashMap::new(),
            texture_order: VecDeque::new(),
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
        self.texture_order.clear();
        while self.results.try_recv().is_ok() {}

        if let Some(cached) = self
            .cache
            .as_mut()
            .and_then(|cache| cache.load(media_key, layout))
        {
            let (thumb_w, thumb_h) = cached.thumb;
            for (pts_ms, frame) in cached.keyframes {
                self.buffer
                    .store_keyframe(generation, pts_ms, thumb_w, thumb_h, frame);
            }
            self.keyframes_complete = cached.meta.keyframes_complete;
            self.scanned_to_ms = cached
                .meta
                .keyframes_scanned_to_ms
                .max(self.buffer.last_pts().unwrap_or(0));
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

    /// Slot layout of the active media.
    pub fn layout(&self) -> Option<Layout> {
        self.buffer.layout()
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

    /// Persist the keyframes stored since the last checkpoint plus the
    /// metadata/watermark.
    fn checkpoint(&mut self) {
        if self.pending_keyframes.is_empty() && !self.dirty {
            return;
        }
        let Some(cache) = self.cache.as_mut() else {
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
        let meta = StoredMeta {
            keyframes: self.buffer.keyframes().iter().map(|(pts, _)| *pts).collect(),
            keyframes_complete: self.keyframes_complete,
            keyframes_scanned_to_ms: self.scanned_to_ms,
        };
        let pending: Vec<(u64, &Frame)> = self
            .pending_keyframes
            .iter()
            .filter_map(|pts| self.buffer.frame_at(*pts).map(|frame| (*pts, frame)))
            .collect();
        match cache.checkpoint(key, layout, thumb, &pending, &meta) {
            Ok(()) => {
                self.pending_keyframes.clear();
                self.dirty = false;
            }
            Err(error) => {
                eprintln!("vidcraft: storyboard cache checkpoint failed: {error}");
                self.pending_keyframes.clear();
            }
        }
    }

    /// Hover lookup: the keyframe nearest to `time_s`, as a RAM hit plus an
    /// on-demand texture upload. Never decodes and never reads the cache.
    pub fn lookup(&mut self, ctx: &egui::Context, time_s: f64) -> Option<ThumbnailHit> {
        let _layout = self.buffer.layout()?;
        let target_ms = (time_s.max(0.0) * 1000.0).round() as u64;
        // While the scan runs, do not chase its moving frontier: positions
        // beyond the watermark have no known nearest keyframe yet, and the
        // last scanned one would keep changing under a still cursor. Show no
        // image there (the tooltip stays at the cursor time) until the scan
        // reaches it.
        if self.phase == Phase::Scan && !self.keyframes_complete && target_ms > self.scanned_to_ms {
            return None;
        }
        let pts_ms = self.buffer.nearest_keyframe(target_ms)?;
        let texture = self.texture_for_keyframe(ctx, pts_ms)?;
        Some(ThumbnailHit {
            time: pts_ms as f64 / 1000.0,
            texture,
        })
    }

    fn texture_for_keyframe(
        &mut self,
        ctx: &egui::Context,
        pts_ms: u64,
    ) -> Option<TextureHandle> {
        let key = TextureKey::Keyframe(pts_ms);
        if let Some(texture) = self.textures.get(&key) {
            let texture = texture.clone();
            self.touch(key);
            return Some(texture);
        }
        let data = &self.buffer.frame_at(pts_ms)?.data;
        let (width, height, rgba) = jpeg_to_rgba(data)?;
        let image = egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba);
        let texture = ctx.load_texture(
            format!("storyboard-kf-{pts_ms}"),
            image,
            egui::TextureOptions::LINEAR,
        );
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

    /// Keyframes held in RAM.
    pub fn loaded(&self) -> usize {
        self.buffer.loaded_keyframes()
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
        self.texture_order.clear();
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

    fn service_with(layout: Layout, key: &str) -> StoryboardService {
        let mut service = StoryboardService::new();
        service.buffer.reset(key.to_string(), layout, Generation(1));
        service.next_generation = 1;
        service
    }

    #[test]
    fn keyframes_stay_sorted_and_nearest_is_exact() {
        let layout = Layout { fps: 10, slot_count: 300, duration_ms: 30_000 };
        let mut service = service_with(layout, "1111222233334444");
        for pts in [20_000u64, 0, 10_000] {
            assert!(service
                .buffer
                .store_keyframe(Generation(1), pts, 16, 9, frame()));
        }
        // Duplicate PTS is ignored.
        assert!(!service
            .buffer
            .store_keyframe(Generation(1), 10_000, 16, 9, frame()));
        // Stale generation is ignored.
        assert!(!service
            .buffer
            .store_keyframe(Generation(2), 15_000, 16, 9, frame()));

        assert_eq!(service.buffer.nearest_keyframe(0), Some(0));
        assert_eq!(service.buffer.nearest_keyframe(4_999), Some(0));
        assert_eq!(service.buffer.nearest_keyframe(5_001), Some(10_000));
        assert_eq!(service.buffer.nearest_keyframe(14_999), Some(10_000));
        assert_eq!(service.buffer.nearest_keyframe(15_001), Some(20_000));
        assert_eq!(service.buffer.nearest_keyframe(99_000), Some(20_000));
    }

    #[test]
    fn lookup_is_a_ram_keyframe_with_an_on_demand_texture() {
        let layout = Layout { fps: 10, slot_count: 300, duration_ms: 30_000 };
        let mut service = service_with(layout, "1111222233334444");
        service.buffer.store_keyframe(Generation(1), 10_000, 16, 9, frame());
        service.buffer.store_keyframe(Generation(1), 20_000, 16, 9, frame());
        let ctx = ctx();
        let hit = service.lookup(&ctx, 12.0).expect("keyframe hit");
        assert_eq!(hit.time, 10.0);
        let hit = service.lookup(&ctx, 25.0).expect("keyframe hit");
        assert_eq!(hit.time, 20.0);
        // No keyframe at all: no image.
        let mut empty = service_with(layout, "5555666677778888");
        empty.buffer = StoryboardBuffer::new();
        assert!(empty.lookup(&ctx, 1.0).is_none());
    }

    #[test]
    fn lookup_does_not_chase_the_moving_scan_frontier() {
        let layout = Layout { fps: 10, slot_count: 600, duration_ms: 60_000 };
        let mut service = service_with(layout, "9999000011112222");
        service.phase = Phase::Scan;
        service.buffer.store_keyframe(Generation(1), 0, 16, 9, frame());
        service.buffer.store_keyframe(Generation(1), 5_000, 16, 9, frame());
        service.scanned_to_ms = 5_000;
        let ctx = ctx();
        // Behind the frontier the answer is already stable.
        assert_eq!(service.lookup(&ctx, 3.0).map(|hit| hit.time), Some(5.0));
        // Ahead of it: no image while the scan is still moving (the tooltip
        // keeps the cursor time instead of following the frontier).
        assert!(service.lookup(&ctx, 20.0).is_none());
        // The frontier advancing must not change the answer for a still cursor.
        service.buffer.store_keyframe(Generation(1), 15_000, 16, 9, frame());
        service.scanned_to_ms = 15_000;
        assert!(service.lookup(&ctx, 20.0).is_none());
        // Once the scan is complete the nearest keyframe is shown.
        service.keyframes_complete = true;
        service.phase = Phase::Done;
        service.scanned_to_ms = layout.duration_ms;
        assert_eq!(service.lookup(&ctx, 20.0).map(|hit| hit.time), Some(15.0));
    }

    #[test]
    fn active_media_is_pinned_in_the_cache_until_reset() {
        let dir = std::env::temp_dir().join(format!("vidcraft-storyboard-pin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("cache.db");
        let mut service = StoryboardService::new();
        service.set_cache(StoryboardCache::open(&cache_path, 1024 * 1024).ok());
        service.set_pins_active_media(true);
        // No real media needed: the scan child fails its probe and exits.
        service.set_media("/nonexistent/movie.mp4", "0123456789abcdef", 1_000, Some(30.0));
        {
            let cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache reopen");
            assert!(cache.is_pinned("0123456789abcdef"), "active media must be pinned");
        }
        service.reset();
        {
            let cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache reopen");
            assert!(!cache.is_pinned("0123456789abcdef"), "reset must unpin");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn media_key_identifies_the_active_storyboard() {
        let layout = Layout { fps: 10, slot_count: 300, duration_ms: 30_000 };
        let service = service_with(layout, "abcdefabcdefabcd");
        assert_eq!(service.media_key(), Some("abcdefabcdefabcd"));
    }

    #[test]
    fn only_a_texture_window_is_kept_on_the_gpu() {
        let layout = Layout { fps: 10, slot_count: 300, duration_ms: 30_000 };
        let mut service = service_with(layout, "1111222233334444");
        for i in 0..(TEXTURE_WINDOW + 20) {
            let pts = i as u64 * 100;
            service.buffer.store_keyframe(Generation(1), pts, 16, 9, frame());
        }
        let ctx = ctx();
        for i in 0..(TEXTURE_WINDOW + 20) {
            let pts = i as u64 * 100;
            assert!(service.texture_for_keyframe(&ctx, pts).is_some());
        }
        assert!(service.textures.len() <= TEXTURE_WINDOW);
        // The oldest keys were evicted from the window (JPEGs stay in RAM).
        assert!(service.buffer.frame_at(0).is_some());
    }

    #[test]
    fn poll_stores_keyframes_with_a_budget_and_ignores_stale_generations() {
        let layout = Layout { fps: 10, slot_count: 300, duration_ms: 30_000 };
        let mut service = service_with(layout, "1111222233334444");
        for i in 0..RESULT_BUDGET {
            let _ = service.result_tx.send(GeneratedItem::Keyframe {
                generation: Generation(1),
                pts_ms: i as u64 * 100,
                width: 16,
                height: 9,
                frame: frame(),
            });
        }
        // One more than the budget is processed per poll.
        let _ = service.result_tx.send(GeneratedItem::Keyframe {
            generation: Generation(1),
            pts_ms: 500_000,
            width: 16,
            height: 9,
            frame: frame(),
        });
        service.poll();
        assert_eq!(service.loaded(), RESULT_BUDGET);
        // Stale generation is dropped.
        let _ = service.result_tx.send(GeneratedItem::Keyframe {
            generation: Generation(9),
            pts_ms: 1,
            width: 16,
            height: 9,
            frame: frame(),
        });
        service.poll();
        assert_eq!(service.loaded(), RESULT_BUDGET + 1);
    }

    #[test]
    fn keyframe_completion_persists_meta_and_watermark() {
        let layout = Layout { fps: 10, slot_count: 300, duration_ms: 30_000 };
        let dir = std::env::temp_dir().join(format!("vidcraft-storyboard-kfonly-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("cache.db");
        let mut service = service_with(layout, "0123456789abcdef");
        service.set_cache(StoryboardCache::open(&cache_path, 1024 * 1024).ok());
        service.phase = Phase::Scan;
        service.path = Some("/tmp/in.mp4".to_string());
        service.result_tx.send(GeneratedItem::Keyframe {
            generation: Generation(1),
            pts_ms: 5_000,
            width: 16,
            height: 9,
            frame: frame(),
        }).unwrap();
        service.result_tx.send(GeneratedItem::KeyframesComplete {
            generation: Generation(1),
            keyframes_ms: vec![5_000],
        }).unwrap();
        service.poll();
        assert!(service.keyframes_complete);
        assert_eq!(service.phase, Phase::Done);

        let mut cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache reopen");
        let cached = cache.load("0123456789abcdef", layout).expect("cached");
        assert!(cached.meta.keyframes_complete);
        assert_eq!(cached.meta.keyframes, vec![5_000]);
        assert_eq!(cached.meta.keyframes_scanned_to_ms, layout.duration_ms);
        assert_eq!(cached.keyframes.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn complete_cache_restores_without_a_scanner() {
        let layout = Layout::for_media(3_000, Some(30.0));
        let dir = std::env::temp_dir().join(format!("vidcraft-storyboard-restore-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("cache.db");
        {
            let mut cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache");
            cache
                .checkpoint(
                    "0123456789abcdef",
                    layout,
                    (16, 9),
                    &[(0, &frame())],
                    &StoredMeta {
                        keyframes: vec![0],
                        keyframes_complete: true,
                        keyframes_scanned_to_ms: layout.duration_ms,
                    },
                )
                .expect("store");
        }
        let mut service = StoryboardService::new();
        service.set_cache(StoryboardCache::open(&cache_path, 1024 * 1024).ok());
        service.set_media("/tmp/in.mp4", "0123456789abcdef", layout.duration_ms, Some(30.0));
        assert!(service.scanner.is_none(), "complete cache needs no child");
        assert_eq!(service.phase, Phase::Done);
        assert_eq!(service.loaded(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_entry_is_treated_as_stale_and_rescanned() {
        let layout = Layout { fps: 10, slot_count: 30, duration_ms: 3_000 };
        let dir = std::env::temp_dir().join(format!("vidcraft-storyboard-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("cache.db");
        {
            let cache = crate::cache::open(&cache_path).expect("raw cache");
            // Old-model rows: a storyboard row without storyboard_meta.
            cache
                .execute(
                    "INSERT INTO storyboards (key, fps, slot_count, duration_ms, thumb_w, thumb_h, bytes, last_used)
                     VALUES ('0123456789abcdef', 10, 30, 3000, 16, 9, 0, 0)",
                    [],
                )
                .expect("insert legacy");
        }
        let mut service = StoryboardService::new();
        service.set_cache(StoryboardCache::open(&cache_path, 1024 * 1024).ok());
        service.set_media("/tmp/in.mp4", "0123456789abcdef", layout.duration_ms, Some(30.0));
        assert!(service.phase == Phase::Scan, "legacy entry must trigger a scan");
        assert!(service.scanner.is_some());
        service.disable();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disable_clears_runtime_state_without_writing_cache() {
        let layout = Layout { fps: 10, slot_count: 30, duration_ms: 3_000 };
        let dir = std::env::temp_dir().join(format!("vidcraft-storyboard-disable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("cache.db");
        let mut service = service_with(layout, "0123456789abcdef");
        service.set_cache(StoryboardCache::open(&cache_path, 1024 * 1024).ok());
        service.buffer.store_keyframe(Generation(1), 0, 16, 9, frame());
        service.disable();
        assert_eq!(service.loaded(), 0);
        assert!(service.media_key().is_none());
        let mut cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache reopen");
        assert!(cache.load("0123456789abcdef", layout).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn incomplete_scan_persists_watermark_for_resume() {
        let layout = Layout { fps: 10, slot_count: 300, duration_ms: 30_000 };
        let dir = std::env::temp_dir().join(format!("vidcraft-storyboard-resume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let cache_path = dir.join("cache.db");
        let mut service = service_with(layout, "0011223344556677");
        service.set_cache(StoryboardCache::open(&cache_path, 1024 * 1024).ok());
        service.phase = Phase::Scan;
        service.path = Some("/tmp/in.mp4".to_string());
        service.result_tx.send(GeneratedItem::Keyframe {
            generation: Generation(1),
            pts_ms: 12_000,
            width: 16,
            height: 9,
            frame: frame(),
        }).unwrap();
        service.poll();
        service.checkpoint();

        let mut cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache reopen");
        let cached = cache.load("0011223344556677", layout).expect("cached");
        assert!(!cached.meta.keyframes_complete);
        assert_eq!(cached.meta.keyframes_scanned_to_ms, 12_000);
        assert_eq!(cached.meta.keyframes, vec![12_000]);
        let _ = std::fs::remove_dir_all(&dir);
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
        let root = std::env::temp_dir().join(format!("vidcraft-legacy-cleanup-{}", std::process::id()));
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
}
