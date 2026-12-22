//! GPU texture window of the storyboard service: a bounded LRU plus the
//! keyframe JPEG -> RGBA decode.

use std::collections::{HashMap, VecDeque};

use egui::TextureHandle;

use super::core::{Phase, StoryboardService};

/// GPU textures kept alive (LRU). The JPEG bytes stay in RAM; only the
/// uploaded textures are bounded.
pub(super) const TEXTURE_WINDOW: usize = 128;

/// One hover hit: the exact time of the shown keyframe and its texture.
#[derive(Clone)]
pub struct ThumbnailHit {
    pub time: f64,
    pub texture: TextureHandle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum TextureKey {
    Keyframe(u64),
}

/// Bounded LRU window of uploaded textures.
#[derive(Default)]
pub(super) struct TextureWindow {
    textures: HashMap<TextureKey, TextureHandle>,
    order: VecDeque<TextureKey>,
}

impl TextureWindow {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Texture for `key`, moved to the young end of the LRU.
    pub(super) fn get(&mut self, key: TextureKey) -> Option<TextureHandle> {
        let texture = self.textures.get(&key)?.clone();
        self.touch(key);
        Some(texture)
    }

    pub(super) fn insert(&mut self, key: TextureKey, texture: TextureHandle) {
        self.textures.insert(key, texture);
        self.order.push_back(key);
        while self.len() > TEXTURE_WINDOW {
            if let Some(oldest) = self.order.pop_front() {
                self.textures.remove(&oldest);
            }
        }
    }

    fn touch(&mut self, key: TextureKey) {
        if let Some(index) = self.order.iter().position(|entry| *entry == key) {
            self.order.remove(index);
        }
        self.order.push_back(key);
    }

    pub(super) fn clear(&mut self) {
        self.textures.clear();
        self.order.clear();
    }

    pub(super) fn len(&self) -> usize {
        self.textures.len()
    }
}

/// Decode a stored JPEG frame to RGBA for the GPU. Returns the frame size.
pub(super) fn jpeg_to_rgba(data: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let mut decoder = zune_jpeg::JpegDecoder::new(std::io::Cursor::new(data));
    let rgb = decoder.decode().ok()?;
    let info = decoder.info()?;
    let (width, height) = (info.width as usize, info.height as usize);
    if width == 0 || height == 0 || rgb.len() != width * height * 3 {
        return None;
    }
    // Alpha is constant: fill it once and only copy the RGB triples.
    let mut rgba = vec![255u8; width * height * 4];
    for (source, target) in rgb
        .as_chunks::<3>()
        .0
        .iter()
        .zip(rgba.as_chunks_mut::<4>().0)
    {
        target[..3].copy_from_slice(source);
    }
    Some((width, height, rgba))
}

impl StoryboardService {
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

    pub(super) fn texture_for_keyframe(
        &mut self,
        ctx: &egui::Context,
        pts_ms: u64,
    ) -> Option<TextureHandle> {
        let key = TextureKey::Keyframe(pts_ms);
        if let Some(texture) = self.textures.get(key) {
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
        self.textures.insert(key, texture.clone());
        Some(texture)
    }
}
