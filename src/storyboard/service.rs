//! In-memory storyboard service: every frame of the active media is kept in
//! RAM (the working set, no RAM budget by policy), while only a small window
//! of GPU textures is uploaded around the pointer. Hover is a slot lookup - no
//! decode, seek or file IO ever happens on the hover path. Storyboards are
//! also persisted in a SQLite cache (2 GiB LRU, checkpointed while decoding)
//! so reopening a video resumes instead of decoding it again.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, Receiver, Sender};

use egui::TextureHandle;

use super::cache::StoryboardCache;
use super::generator::{
    Frame, GenerateRequest, GeneratedFrame, Generator, SpawnOptions, MAX_DECODE_THREADS,
};
use super::map::Layout;

/// Media generation: results from an older generation are ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Generation(pub u64);

/// GPU textures kept uploaded at once (the frames themselves all stay in RAM,
/// so this only bounds VRAM, not the storyboard).
const TEXTURE_WINDOW: usize = 128;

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
    slots: Vec<Option<Frame>>,
    loaded: usize,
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
        self.loaded = 0;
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

    /// Store one frame; false when it is stale (old generation) or out of range.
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
            self.loaded += 1;
        }
        *target = Some(frame);
        self.frame_size = Some((width, height));
        true
    }

    pub fn frame(&self, slot: usize) -> Option<&Frame> {
        self.slots.get(slot)?.as_ref()
    }

    pub fn loaded(&self) -> usize {
        self.loaded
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
    generator: Option<Generator>,
    results: Receiver<GeneratedFrame>,
    result_tx: Sender<GeneratedFrame>,
    next_generation: u64,
    textures: HashMap<usize, TextureHandle>,
    texture_order: VecDeque<usize>,
    cache: Option<StoryboardCache>,
    /// Slots stored since the last cache checkpoint (resume safety).
    pending_slots: Vec<usize>,
    /// Decoder threads for the ffmpeg child (Preferences; 1 = default).
    threads: usize,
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
        }
    }

    /// Decoder threads used by the next ffmpeg child (clamped to [1, 8]).
    pub fn set_threads(&mut self, threads: usize) {
        self.threads = threads.clamp(1, MAX_DECODE_THREADS);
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
        // Take what the outgoing generator already produced before dropping it.
        self.drain_results(usize::MAX);
        self.checkpoint();
        self.save_if_complete();
        self.generator = None;
        self.pending_slots.clear();
        self.next_generation = self.next_generation.wrapping_add(1);
        let generation = Generation(self.next_generation);
        let layout = Layout::for_media(duration_ms, source_fps);
        self.buffer.reset(media_key.to_string(), layout, generation);
        self.textures.clear();
        self.texture_order.clear();
        while self.results.try_recv().is_ok() {}
        if let Some(cached) = self
            .cache
            .as_mut()
            .and_then(|cache| cache.load(media_key, layout))
        {
            let complete = cached.complete;
            let resume: Vec<bool> = cached.frames.iter().map(Option::is_some).collect();
            let (thumb_w, thumb_h) = cached.thumb;
            for (slot, frame) in cached.frames.into_iter().enumerate() {
                if let Some(frame) = frame {
                    self.buffer
                        .store(generation, slot, thumb_w, thumb_h, frame);
                }
            }
            if complete {
                return;
            }
            // Resume: the scheduler skips the restored slots and continues
            // at the first gap after them.
            self.generator = Some(Generator::spawn_with(
                GenerateRequest {
                    generation,
                    path: path.to_string(),
                    layout,
                },
                self.result_tx.clone(),
                SpawnOptions {
                    resume,
                    threads: Some(self.threads),
                },
            ));
            return;
        }
        self.generator = Some(Generator::spawn_with(
            GenerateRequest {
                generation,
                path: path.to_string(),
                layout,
            },
            self.result_tx.clone(),
            SpawnOptions {
                resume: Vec::new(),
                threads: Some(self.threads),
            },
        ));
    }

    /// Media closed: cancel the generator and free every frame and texture.
    pub fn reset(&mut self) {
        self.drain_results(usize::MAX);
        self.checkpoint();
        self.save_if_complete();
        self.generator = None;
        self.pending_slots.clear();
        self.buffer = StoryboardBuffer::new();
        self.textures.clear();
        self.texture_order.clear();
        while self.results.try_recv().is_ok() {}
    }

    /// Store freshly generated frames (bounded per call so the UI never
    /// stalls on a burst). Persists the storyboard once generation finishes.
    pub fn poll(&mut self) {
        self.drain_results(RESULT_BUDGET);
        if self.pending_slots.len() >= CHECKPOINT_FRAMES {
            self.checkpoint();
        }
        let finished = self
            .generator
            .as_ref()
            .is_some_and(Generator::is_finished);
        if finished {
            // The thread is done: one empty read means every frame it
            // produced has been stored, so the storyboard can be persisted.
            match self.results.try_recv() {
                Ok(generated) => self.store_generated(generated),
                Err(_) => {
                    self.checkpoint();
                    self.save_if_complete();
                    // Drop joins the already finished thread.
                    self.generator = None;
                }
            }
        }
    }

    fn store_generated(&mut self, generated: GeneratedFrame) {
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
        }
    }

    fn drain_results(&mut self, budget: usize) {
        for _ in 0..budget {
            let Ok(generated) = self.results.try_recv() else {
                break;
            };
            self.store_generated(generated);
        }
    }

    /// Persist the slots stored since the last checkpoint, so a killed app
    /// resumes instead of decoding from zero.
    fn checkpoint(&mut self) {
        if self.pending_slots.is_empty() {
            return;
        }
        let Some(cache) = self.cache.as_mut() else {
            self.pending_slots.clear();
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
            Ok(()) => self.pending_slots.clear(),
            Err(error) => {
                eprintln!("vidcraft: storyboard cache checkpoint failed: {error}");
                self.pending_slots.clear();
            }
        }
    }

    /// Write the active storyboard to the cache when every slot is present.
    /// Called when the generator finishes, before the media changes and at
    /// shutdown; it atomically replaces the incremental checkpoints.
    fn save_if_complete(&mut self) {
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
        }
    }

    /// Hover lookup: the image of the slot covering `time_s`, if present in
    /// RAM. Its texture is uploaded on demand (one small upload), never a
    /// decode or a seek.
    pub fn lookup(&mut self, ctx: &egui::Context, time_s: f64) -> Option<ThumbnailHit> {
        let layout = self.buffer.layout()?;
        let slot = layout.slot_for_time(time_s);
        let texture = self.texture_for_slot(ctx, slot);
        if texture.is_none() {
            // Nothing there yet: ask the generator scheduler to prioritize it.
            if let Some(generator) = &self.generator {
                generator.demand(time_s);
            }
        }
        Some(ThumbnailHit {
            time: layout.time_for_slot(slot),
            texture: texture?,
        })
    }

    /// Commit (click/release): demand bypassing hover debounce.
    pub fn demand_commit(&self, time_s: f64) {
        if let Some(generator) = &self.generator {
            generator.demand_commit(time_s);
        }
    }

    fn texture_for_slot(
        &mut self,
        ctx: &egui::Context,
        slot: usize,
    ) -> Option<TextureHandle> {
        if let Some(texture) = self.textures.get(&slot) {
            let texture = texture.clone();
            self.touch(slot);
            return Some(texture);
        }
        let data = &self.buffer.frame(slot)?.data;
        // JPEG stays in RAM; RGBA exists only for the GPU upload.
        let (width, height, rgba) = jpeg_to_rgba(data)?;
        let image = egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba);
        let texture = ctx.load_texture(
            format!("storyboard-{slot}"),
            image,
            egui::TextureOptions::LINEAR,
        );
        self.textures.insert(slot, texture.clone());
        self.texture_order.push_back(slot);
        while self.texture_order.len() > TEXTURE_WINDOW {
            if let Some(oldest) = self.texture_order.pop_front() {
                self.textures.remove(&oldest);
            }
        }
        Some(texture)
    }

    fn touch(&mut self, slot: usize) {
        if let Some(index) = self.texture_order.iter().position(|entry| *entry == slot) {
            self.texture_order.remove(index);
        }
        self.texture_order.push_back(slot);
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

    fn generated(generation: Generation, slot: usize) -> GeneratedFrame {
        GeneratedFrame {
            generation,
            slot,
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
    fn a_complete_cached_storyboard_is_restored_without_a_generator() {
        let dir = std::env::temp_dir().join(format!(
            "vidcraft-storyboard-service-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("storyboard.db");
        let layout = Layout::for_media(60_000, Some(30.0));
        let frames: Vec<Option<Frame>> = (0..layout.slot_count)
            .map(|_| {
                Some(Frame {
                    data: TINY_JPEG.to_vec(),
                })
            })
            .collect();
        let mut cache = StoryboardCache::open(&path, 1 << 20).unwrap();
        cache
            .store("0123456789abcdef", layout, (16, 9), &frames)
            .unwrap();

        let mut service = StoryboardService::new();
        service.set_cache(Some(cache));
        service.set_media("/media/movie.mkv", "0123456789abcdef", 60_000, Some(30.0));
        assert_eq!(service.loaded(), layout.slot_count);
        assert!(
            service.generator.is_none(),
            "a cache hit must not spawn ffmpeg"
        );
        assert_eq!(service.media_key(), Some("0123456789abcdef"));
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
}
