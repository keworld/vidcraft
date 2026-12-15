//! In-memory storyboard service: every frame of the active media is kept in
//! RAM (no RAM budget by policy), while only a small window of GPU textures is
//! uploaded around the pointer. Hover is a slot lookup - no decode, seek or
//! file IO ever happens on the hover path. Nothing is written to disk.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, Receiver, Sender};

use egui::TextureHandle;

use super::generator::{Frame, GenerateRequest, GeneratedFrame, Generator};
use super::map::Layout;

/// Media generation: results from an older generation are ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Generation(pub u64);

/// GPU textures kept uploaded at once (the frames themselves all stay in RAM,
/// so this only bounds VRAM, not the storyboard).
const TEXTURE_WINDOW: usize = 128;

/// How many generated frames are stored per UI frame (bounded memcpy work).
const RESULT_BUDGET: usize = 64;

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
        }
    }

    /// (Re)start generation for a media. The previous generator is cancelled
    /// (killed and reaped) and every old frame/texture is dropped.
    pub fn set_media(&mut self, path: &str, media_key: &str, duration_ms: u64) {
        self.generator = None;
        self.next_generation = self.next_generation.wrapping_add(1);
        let generation = Generation(self.next_generation);
        let layout = Layout::for_duration(duration_ms);
        self.buffer.reset(media_key.to_string(), layout, generation);
        self.textures.clear();
        self.texture_order.clear();
        while self.results.try_recv().is_ok() {}
        self.generator = Some(Generator::spawn(
            GenerateRequest {
                generation,
                path: path.to_string(),
                layout,
            },
            self.result_tx.clone(),
        ));
    }

    /// Media closed: cancel the generator and free every frame and texture.
    pub fn reset(&mut self) {
        self.generator = None;
        self.buffer = StoryboardBuffer::new();
        self.textures.clear();
        self.texture_order.clear();
        while self.results.try_recv().is_ok() {}
    }

    /// Store freshly generated frames (bounded per call so the UI never
    /// stalls on a burst).
    pub fn poll(&mut self) {
        for _ in 0..RESULT_BUDGET {
            let Ok(generated) = self.results.try_recv() else {
                break;
            };
            if generated.generation != self.buffer.generation() {
                continue;
            }
            self.buffer.store(
                generated.generation,
                generated.slot,
                generated.width,
                generated.height,
                generated.frame,
            );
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
            // Nothing there yet: the generator serves this window before any
            // background work.
            if let Some(generator) = &self.generator {
                generator.demand(time_s);
            }
        }
        Some(ThumbnailHit {
            time: layout.time_for_slot(slot),
            texture: texture?,
        })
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
        let (width, height) = self.buffer.frame_size()?;
        let data = &self.buffer.frame(slot)?.data;
        // YUV stays in RAM; RGBA exists only for the GPU upload.
        let rgba = yuv420_to_rgba(width, height, data)?;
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
}

/// Convert a YUV 4:2:0 frame (ffmpeg's native output) to RGBA for the GPU.
pub fn yuv420_to_rgba(width: usize, height: usize, data: &[u8]) -> Option<Vec<u8>> {
    let y_size = width.checked_mul(height)?;
    let chroma_w = width.div_ceil(2);
    let chroma_h = height.div_ceil(2);
    let uv_size = chroma_w.checked_mul(chroma_h)?;
    if data.len() < y_size + uv_size * 2 {
        return None;
    }
    let (luma, chroma) = data.split_at(y_size);
    let (u_plane, v_plane) = chroma.split_at(uv_size);
    let mut rgba = Vec::with_capacity(y_size * 4);
    for row in 0..height {
        for col in 0..width {
            let y = f32::from(luma[row * width + col]);
            let u = f32::from(u_plane[(row / 2) * chroma_w + col / 2]) - 128.0;
            let v = f32::from(v_plane[(row / 2) * chroma_w + col / 2]) - 128.0;
            let r = (y + 1.402 * v).clamp(0.0, 255.0) as u8;
            let g = (y - 0.344_136 * u - 0.714_136 * v).clamp(0.0, 255.0) as u8;
            let b = (y + 1.772 * u).clamp(0.0, 255.0) as u8;
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    Some(rgba)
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
    use crate::storyboard::map::{FRAME_BYTES, THUMB_H, THUMB_W};

    fn ctx() -> egui::Context {
        egui::Context::default()
    }

    fn frame() -> Frame {
        Frame {
            data: vec![1; FRAME_BYTES],
        }
    }

    fn generated(generation: Generation, slot: usize) -> GeneratedFrame {
        GeneratedFrame {
            generation,
            slot,
            width: THUMB_W,
            height: THUMB_H,
            frame: frame(),
        }
    }

    #[test]
    fn frames_are_bounded_and_generation_guarded() {
        let layout = Layout::for_duration(60_000);
        let mut buffer = StoryboardBuffer::new();
        buffer.reset("file".to_string(), layout, Generation(2));
        assert!(buffer.store(Generation(2), 0, THUMB_W, THUMB_H, frame()));
        assert_eq!(buffer.loaded(), 1);
        assert!(buffer.frame(0).is_some());
        // Old generation and out-of-range are rejected.
        assert!(!buffer.store(Generation(1), 1, THUMB_W, THUMB_H, frame()));
        assert!(!buffer.store(Generation(2), layout.slot_count, THUMB_W, THUMB_H, frame()));
        assert_eq!(buffer.loaded(), 1);
        // A new media drops everything.
        buffer.reset("other".to_string(), layout, Generation(3));
        assert_eq!(buffer.loaded(), 0);
        assert!(buffer.frame(0).is_none());
    }

    #[test]
    fn lookup_is_a_ram_slot_with_an_on_demand_texture() {
        let ctx = ctx();
        let layout = Layout::for_duration(10_000);
        let mut service = StoryboardService::new();
        service.buffer.reset("file".to_string(), layout, Generation(1));
        // Nothing loaded -> no hit and no texture.
        assert!(service.lookup(&ctx, 1.0).is_none());
        service.buffer.store(Generation(1), 3, THUMB_W, THUMB_H, frame());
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
            service.buffer.store(Generation(1), slot, THUMB_W, THUMB_H, frame());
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
    fn yuv420_converts_to_rgba() {
        // 2x2: four luma samples, one U and one V.
        let black = vec![0, 0, 0, 0, 128, 128];
        let rgba = yuv420_to_rgba(2, 2, &black).unwrap();
        assert_eq!(&rgba[..4], &[0, 0, 0, 255]);
        // Neutral chroma stays achromatic.
        let gray = vec![128, 128, 128, 128, 128, 128];
        let rgba = yuv420_to_rgba(2, 2, &gray).unwrap();
        assert_eq!(&rgba[..4], &[128, 128, 128, 255]);
        // Red-dominant chroma stays red-dominant.
        let red = vec![76, 76, 76, 76, 85, 255];
        let rgba = yuv420_to_rgba(2, 2, &red).unwrap();
        assert!(rgba[0] > 200 && rgba[1] < 20 && rgba[2] < 20, "{rgba:?}");
        // Truncated data is rejected.
        assert_eq!(yuv420_to_rgba(2, 2, &[0; 5]), None);
        // Odd sizes round the chroma plane up.
        assert!(yuv420_to_rgba(3, 3, &[128; 9 + 4 + 4]).is_some());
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
