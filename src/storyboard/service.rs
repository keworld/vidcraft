//! In-memory storyboard service: RAM-only slot textures of the active media,
//! fed by the background ffmpeg generator. Hover is an O(1) lookup - no decode,
//! seek or file read ever happens on the hover path. Nothing is written to disk.

use std::sync::mpsc::{self, Receiver, Sender};

use egui::TextureHandle;

use super::generator::{GenerateRequest, GeneratedFrame, Generator};
use super::map::Layout;

/// Media generation: results from an older generation are ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Generation(pub u64);

/// One loaded slot: the pixels live in the egui texture (GPU), not in RAM.
#[derive(Clone)]
pub struct SlotTexture {
    pub texture: TextureHandle,
}

/// RAM-only slots of the active media.
#[derive(Default)]
pub struct StoryboardBuffer {
    generation: Generation,
    media_key: Option<String>,
    layout: Option<Layout>,
    slots: Vec<Option<SlotTexture>>,
}

impl StoryboardBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start a new media/generation, dropping every slot.
    pub fn reset(&mut self, media_key: String, layout: Layout, generation: Generation) {
        self.media_key = Some(media_key);
        self.layout = Some(layout);
        self.generation = generation;
        self.slots = (0..layout.slot_count).map(|_| None).collect();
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

    /// Store a slot texture; false when it is stale or out of range.
    pub fn store(&mut self, generation: Generation, slot: usize, texture: SlotTexture) -> bool {
        if generation != self.generation {
            return false;
        }
        let Some(target) = self.slots.get_mut(slot) else {
            return false;
        };
        *target = Some(texture);
        true
    }

    pub fn texture(&self, slot: usize) -> Option<&TextureHandle> {
        self.slots.get(slot)?.as_ref().map(|slot| &slot.texture)
    }

    pub fn loaded(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }
}

/// One hover hit: the representative time of the slot and its texture.
#[derive(Clone)]
pub struct ThumbnailHit {
    pub time: f64,
    pub texture: TextureHandle,
}

/// UI-side storyboard service: owns the buffer, the generator and its results.
pub struct StoryboardService {
    buffer: StoryboardBuffer,
    generator: Option<Generator>,
    results: Receiver<GeneratedFrame>,
    result_tx: Sender<GeneratedFrame>,
    next_generation: u64,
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
        }
    }

    /// (Re)start generation for a media. The previous generator is cancelled
    /// (killed and reaped) and every old slot is dropped.
    pub fn set_media(&mut self, path: &str, media_key: &str, duration_ms: u64) {
        self.generator = None;
        self.next_generation = self.next_generation.wrapping_add(1);
        let generation = Generation(self.next_generation);
        let layout = Layout::for_duration(duration_ms);
        self.buffer.reset(media_key.to_string(), layout, generation);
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

    /// Media closed: cancel the generator and free every slot.
    pub fn reset(&mut self) {
        self.generator = None;
        self.buffer = StoryboardBuffer::new();
        while self.results.try_recv().is_ok() {}
    }

    /// Upload freshly generated frames to textures (bounded per frame so the
    /// UI never stalls on a burst).
    pub fn poll(&mut self, ctx: &egui::Context) {
        const UPLOAD_BUDGET: usize = 2;
        for _ in 0..UPLOAD_BUDGET {
            let Ok(generated) = self.results.try_recv() else {
                break;
            };
            if generated.generation != self.buffer.generation() {
                continue;
            }
            let image = egui::ColorImage::from_rgba_unmultiplied(
                [generated.width, generated.height],
                &generated.frame.rgba,
            );
            let texture = ctx.load_texture(
                format!("storyboard-{}", generated.slot),
                image,
                egui::TextureOptions::LINEAR,
            );
            self.buffer.store(
                generated.generation,
                generated.slot,
                SlotTexture { texture },
            );
        }
    }

    /// O(1) hover lookup: the texture of the slot covering `time_s`, if loaded.
    pub fn lookup(&self, time_s: f64) -> Option<ThumbnailHit> {
        let layout = self.buffer.layout()?;
        let slot = layout.slot_for_time(time_s);
        let texture = self.buffer.texture(slot)?.clone();
        Some(ThumbnailHit {
            time: layout.time_for_slot(slot),
            texture,
        })
    }

    pub fn loaded(&self) -> usize {
        self.buffer.loaded()
    }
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
    use crate::storyboard::generator::Frame;
    use crate::storyboard::map::{FRAME_BYTES, THUMB_H, THUMB_W};

    fn ctx() -> egui::Context {
        egui::Context::default()
    }

    fn texture(ctx: &egui::Context, slot: usize) -> SlotTexture {
        SlotTexture {
            texture: ctx.load_texture(
                format!("test-{slot}"),
                egui::ColorImage::from_rgba_unmultiplied([THUMB_W, THUMB_H], &vec![1; FRAME_BYTES]),
                egui::TextureOptions::NEAREST,
            ),
        }
    }

    #[test]
    fn slots_are_bounded_and_generation_guarded() {
        let ctx = ctx();
        let layout = Layout::for_duration(60_000);
        let mut buffer = StoryboardBuffer::new();
        buffer.reset("file".to_string(), layout, Generation(2));
        assert!(buffer.store(Generation(2), 0, texture(&ctx, 0)));
        assert_eq!(buffer.loaded(), 1);
        assert!(buffer.texture(0).is_some());
        // Old generation and out-of-range are rejected.
        assert!(!buffer.store(Generation(1), 1, texture(&ctx, 1)));
        assert!(!buffer.store(Generation(2), layout.slot_count, texture(&ctx, 2)));
        assert_eq!(buffer.loaded(), 1);
        buffer.reset("other".to_string(), layout, Generation(3));
        assert_eq!(buffer.loaded(), 0);
    }

    #[test]
    fn lookup_is_slot_based() {
        let ctx = ctx();
        let layout = Layout::for_duration(100_000);
        let mut service = StoryboardService::new();
        service.buffer.reset("file".to_string(), layout, Generation(1));
        assert!(service.lookup(10.0).is_none());
        service
            .buffer
            .store(Generation(1), 3, texture(&ctx, 3));
        let hit = service.lookup(layout.time_for_slot(3)).unwrap();
        assert_eq!(hit.time, layout.time_for_slot(3));
    }

    #[test]
    fn poll_uploads_with_a_budget_and_ignores_stale_generations() {
        let ctx = ctx();
        let layout = Layout::for_duration(100_000);
        let mut service = StoryboardService::new();
        service.buffer.reset("file".to_string(), layout, Generation(2));
        let frame = || Frame {
            rgba: vec![0; FRAME_BYTES],
        };
        for slot in 0..4 {
            let _ = service.result_tx.send(GeneratedFrame {
                generation: Generation(2),
                slot,
                width: THUMB_W,
                height: THUMB_H,
                frame: frame(),
            });
        }
        let _ = service.result_tx.send(GeneratedFrame {
            generation: Generation(1),
            slot: 9,
            width: THUMB_W,
            height: THUMB_H,
            frame: frame(),
        });
        service.poll(&ctx);
        assert_eq!(service.loaded(), 2, "two uploads per poll");
        service.poll(&ctx);
        assert_eq!(service.loaded(), 4);
        // The stale generation never lands.
        service.poll(&ctx);
        assert_eq!(service.loaded(), 4);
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
