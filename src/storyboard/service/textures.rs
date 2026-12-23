//! GPU texture window of the storyboard service: a bounded LRU plus the
//! keyframe JPEG -> RGBA decode.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, Sender};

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

/// One JPEG to decode off the UI thread.
struct DecodeJob {
    pts_ms: u64,
    data: Vec<u8>,
}

/// Decoded RGBA for one PTS.
struct DecodeResult {
    pts_ms: u64,
    image: Option<egui::ColorImage>,
}

/// Off-thread JPEG decoder with a one-frame pipeline: a request is made in
/// one frame and its result is consumed in the next, so the shown image is
/// never more than one frame old.
pub(super) struct DecodeWorker {
    jobs: Sender<DecodeJob>,
    results: Receiver<DecodeResult>,
    in_flight: Option<u64>,
    /// egui pass of the last request/wait: at most one decode per frame.
    last_pass: u64,
}

impl DecodeWorker {
    fn new(ctx: egui::Context) -> Self {
        let (jobs, job_rx) = std::sync::mpsc::channel();
        let (result_tx, results) = std::sync::mpsc::channel();
        std::thread::spawn(move || decode_worker(job_rx, result_tx, ctx));
        Self {
            jobs,
            results,
            in_flight: None,
            last_pass: u64::MAX,
        }
    }

    /// Upload every finished decode, waiting for the in-flight one so the
    /// next image is exactly one frame late (never more). Returns the PTS that
    /// was settled. The timeout keeps a broken worker from hanging the UI.
    fn settle(&mut self, ctx: &egui::Context, textures: &mut TextureWindow) -> Option<u64> {
        let wanted = self.in_flight.take()?;
        while let Ok(result) = self
            .results
            .recv_timeout(std::time::Duration::from_millis(50))
        {
            if let Some(image) = result.image {
                let texture = ctx.load_texture(
                    format!("storyboard-kf-{}", result.pts_ms),
                    image,
                    egui::TextureOptions::LINEAR,
                );
                textures.insert(TextureKey::Keyframe(result.pts_ms), texture);
            }
            if result.pts_ms == wanted {
                break;
            }
        }
        Some(wanted)
    }

    fn request(&mut self, pts_ms: u64, data: &[u8]) {
        if self
            .jobs
            .send(DecodeJob {
                pts_ms,
                data: data.to_vec(),
            })
            .is_ok()
        {
            self.in_flight = Some(pts_ms);
        }
    }
}

fn decode_worker(jobs: Receiver<DecodeJob>, results: Sender<DecodeResult>, ctx: egui::Context) {
    for job in jobs {
        let image = jpeg_to_rgba(&job.data).map(|(width, height, rgba)| {
            egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba)
        });
        if results
            .send(DecodeResult {
                pts_ms: job.pts_ms,
                image,
            })
            .is_err()
        {
            break;
        }
        // Wake the UI for the result.
        ctx.request_repaint();
    }
}

impl StoryboardService {
    /// Hover lookup: the keyframe nearest to `time_s`, as a RAM hit plus an
    /// on-demand texture upload. Never decodes and never reads the cache.
    pub fn lookup(&mut self, ctx: &egui::Context, time_s: f64) -> Option<ThumbnailHit> {
        let _layout = self.buffer.layout()?;
        if !self.can_preview(time_s) {
            return None;
        }
        let target_ms = (time_s.max(0.0) * 1000.0).round() as u64;
        let pts_ms = self.buffer.nearest_keyframe(target_ms)?;
        let texture = self.texture_for_keyframe(ctx, pts_ms)?;
        Some(ThumbnailHit {
            time: pts_ms as f64 / 1000.0,
            texture,
        })
    }

    /// Whether a preview can be shown for this time: the grid exists and
    /// the scan frontier has passed it. While the scan runs, positions
    /// beyond the watermark have no known nearest keyframe yet, and the last
    /// scanned one would keep changing under a still cursor.
    pub fn can_preview(&self, time_s: f64) -> bool {
        if self.buffer.layout().is_none() {
            return false;
        }
        let target_ms = (time_s.max(0.0) * 1000.0).round() as u64;
        !(self.phase == Phase::Scan && !self.keyframes_complete && target_ms > self.scanned_to_ms)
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
        // At most one decode per frame: the second lookup of the same pass
        // gets whatever the first one settled.
        let pass = ctx.cumulative_pass_nr();
        if self
            .decoder
            .as_ref()
            .is_some_and(|worker| worker.last_pass == pass)
        {
            return None;
        }
        // Lazy window: pull the JPEG from the persistent cache on first use.
        if !self.buffer.has_frame(pts_ms) {
            let media_key = self.buffer.media_key()?.to_string();
            let frame = self
                .cache
                .as_ref()?
                .borrow_mut()
                .load_frame(&media_key, pts_ms)?;
            self.buffer.remember_frame(pts_ms, frame);
        }
        let data = &self.buffer.frame_at(pts_ms)?.data;
        let worker = self
            .decoder
            .get_or_insert_with(|| DecodeWorker::new(ctx.clone()));
        worker.last_pass = pass;
        // Finish the previous request first: its image is one frame old and
        // the pipeline can never fall further behind.
        let settled = worker.settle(ctx, &mut self.textures);
        if let Some(texture) = self.textures.get(key) {
            return Some(texture);
        }
        worker.request(pts_ms, data);
        // The exact image is still decoding: show the settled one (exactly one
        // frame old) instead of blanking the overlay.
        settled.and_then(|pts| self.textures.get(TextureKey::Keyframe(pts)))
    }
}
