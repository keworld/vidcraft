//! Preview thumbnails shared by the file dialog's right panel and the
//! playlist grid.
//!
//! Sources, cheapest first:
//! 1. Dolphin's KDE thumbnail cache (`~/.cache/thumbnails/<size>/md5(file
//!    URL).png` with a `Thumb::MTime` text chunk) - ffmpegthumbs already did
//!    the work.
//! 2. VidCraft's own cache (`<cache>/VidCraft/previews/<file_id>.jpg`).
//! 3. A background ffmpeg job that decodes one frame and stores it in (2).
//!
//! Textures live in a bounded LRU (VRAM is the limit, not RAM).
//!
//! Split by responsibility: [`cache`] (disk caches + image decoders) and
//! [`command`] (ffmpeg argv and its single spawn point).

mod cache;
mod command;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use egui::TextureHandle;
use rusqlite::Connection;

use crate::library::media_types;

use cache::{decode_jpeg, load_cached_image, save_preview};
use command::generate_preview;

/// How often the UI wakes while previews are being generated.
const PENDING_REPAINT: Duration = Duration::from_millis(100);
/// Texture uploads per frame: a burst of finished previews must not stall
/// one frame (the rest arrive over the next frames).
const UPLOAD_BUDGET: usize = 8;

/// The file dialog's single preview.
#[derive(Default)]
pub struct FilePreview {
    path: Option<PathBuf>,
    textures: ThumbnailCache,
    /// Filmstrip overlay of the cached textures (flush when it changes).
    filmstrip: bool,
}

impl FilePreview {
    /// Draw the preview of the selected entry. Loading is cached and, when
    /// needed, generated in the background.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        entry: Option<&egui_file_dialog::DirectoryEntry>,
        filmstrip: bool,
    ) {
        if self.filmstrip != filmstrip {
            // The decoration is baked into the texture: drop the old ones.
            self.filmstrip = filmstrip;
            self.textures.clear();
        }
        let Some(entry) = entry else {
            ui.weak("No file selected");
            return;
        };
        let path = entry.as_path();
        if let Some(name) = path.file_name() {
            ui.label(name.to_string_lossy());
        }
        if path.is_dir() {
            ui.weak("Directory");
            return;
        }
        self.path = Some(path.to_path_buf());
        match self.textures.texture(ui.ctx(), path, filmstrip) {
            Some(texture) => {
                ui.add(
                    egui::Image::new(&texture)
                        .max_width(ui.available_width())
                        .maintain_aspect_ratio(true),
                );
            }
            None if is_video(path) => {
                ui.weak(if self.textures.is_pending() {
                    "Generating preview…"
                } else {
                    "No preview"
                });
            }
            None => {}
        }
        if self.textures.is_pending() {
            ui.ctx().request_repaint_after(PENDING_REPAINT);
        }
    }
}

/// Bounded LRU of preview textures, filled from disk caches or by a
/// background ffmpeg worker.
pub struct ThumbnailCache {
    /// Texture plus its last-use stamp (higher = younger); the oldest stamp
    /// is evicted only when the budget is exceeded.
    entries: HashMap<PathBuf, (TextureHandle, u64)>,
    clock: u64,
    capacity: usize,
    /// Files queued in the worker (one entry each).
    pending: HashSet<PathBuf>,
    /// Files with no preview anywhere: never retried in this session.
    failed: HashSet<PathBuf>,
    jobs: Option<Sender<(PathBuf, bool)>>,
    results: Receiver<PreviewResult>,
    /// Frame of the last result collection (once per frame, not per cell).
    last_collect_frame: u64,
}

struct PreviewResult {
    path: PathBuf,
    image: Option<egui::ColorImage>,
}

impl ThumbnailCache {
    pub fn new(capacity: usize) -> Self {
        // No worker yet: a disconnected receiver means "no results".
        let (_sender, results) = mpsc::channel();
        Self {
            entries: HashMap::new(),
            clock: 0,
            capacity: capacity.max(1),
            pending: HashSet::new(),
            failed: HashSet::new(),
            jobs: None,
            results,
            last_collect_frame: u64::MAX,
        }
    }

    /// Raise the texture budget: a wider/shorter grid can show more cells at
    /// once than the default, and evicting visible cells made them blink.
    pub fn reserve(&mut self, capacity: usize) {
        self.capacity = self.capacity.max(capacity);
    }

    /// One line of counters for the resize probe.
    pub fn probe_stats(&self) -> String {
        format!(
            "tex={} pending={} failed={} cap={}",
            self.entries.len(),
            self.pending.len(),
            self.failed.len(),
            self.capacity
        )
    }

    /// Whether background previews are still being generated (the caller
    /// should keep repainting).
    pub fn is_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// The file's preview texture: cached, decoded from a disk cache, or
    /// requested from the worker (returns None until it is ready).
    pub fn texture(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        filmstrip: bool,
    ) -> Option<TextureHandle> {
        self.collect_results(ctx);
        if let Some((texture, stamp)) = self.entries.get_mut(path) {
            let texture = texture.clone();
            self.clock += 1;
            *stamp = self.clock;
            return Some(texture);
        }
        if self.pending.contains(path) || self.failed.contains(path) {
            return None;
        }
        if path.is_file() {
            // Cache reads, JPEG/PNG decoding and ffmpeg all run in the
            // worker: the UI thread only uploads the finished image.
            self.enqueue(ctx, path, filmstrip);
        }
        None
    }

    fn enqueue(&mut self, ctx: &egui::Context, path: &Path, filmstrip: bool) {
        if self.jobs.is_none() {
            let (job_tx, job_rx) = mpsc::channel::<(PathBuf, bool)>();
            let (result_tx, result_rx) = mpsc::channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || preview_worker(job_rx, result_tx, ctx));
            self.jobs = Some(job_tx);
            self.results = result_rx;
        }
        if let Some(jobs) = &self.jobs {
            if jobs.send((path.to_path_buf(), filmstrip)).is_ok() {
                self.pending.insert(path.to_path_buf());
            }
        }
    }

    fn collect_results(&mut self, ctx: &egui::Context) {
        // Called for every visible cell: do the work once per frame.
        let frame = ctx.cumulative_pass_nr();
        if self.last_collect_frame == frame {
            return;
        }
        self.last_collect_frame = frame;
        for _ in 0..UPLOAD_BUDGET {
            let Ok(result) = self.results.try_recv() else {
                break;
            };
            self.pending.remove(&result.path);
            match result.image {
                Some(image) => {
                    let texture = upload(ctx, &result.path, image);
                    self.insert(result.path, texture);
                }
                None => {
                    self.failed.insert(result.path);
                }
            }
        }
    }

    /// Drop every cached texture (the decoration changed).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    fn insert(&mut self, path: PathBuf, texture: TextureHandle) {
        self.clock += 1;
        self.entries.insert(path, (texture, self.clock));
        while self.entries.len() > self.capacity {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, stamp))| *stamp)
                .map(|(path, _)| path.clone())
            else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }
}

impl Default for ThumbnailCache {
    fn default() -> Self {
        Self::new(64)
    }
}

impl std::fmt::Debug for ThumbnailCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThumbnailCache")
            .field("entries", &self.entries.len())
            .field("pending", &self.pending.len())
            .field("capacity", &self.capacity)
            .finish()
    }
}

fn upload(ctx: &egui::Context, path: &Path, image: egui::ColorImage) -> TextureHandle {
    ctx.load_texture(
        format!("preview:{}", path.display()),
        image,
        egui::TextureOptions::LINEAR,
    )
}

/// Background worker: decode one frame per requested file, store it, and
/// wake the UI.
fn preview_worker(
    jobs: Receiver<(PathBuf, bool)>,
    results: Sender<PreviewResult>,
    ctx: egui::Context,
) {
    // One connection for this thread: SQLite serializes writers, the UI
    // thread never waits on preview I/O.
    let db = crate::cache::open_default();
    for (path, filmstrip) in jobs {
        let image = load_cached_image(db.as_ref(), &path, is_video(&path))
            .or_else(|| {
                if is_video(&path) {
                    generate_and_store(db.as_ref(), &path)
                } else {
                    None
                }
            })
            .map(|image| decorate(image, filmstrip));
        if results.send(PreviewResult { path, image }).is_err() {
            break;
        }
        ctx.request_repaint();
    }
}

/// Decode one frame and keep it in the unified cache for the next run.
fn generate_and_store(db: Option<&Connection>, path: &Path) -> Option<egui::ColorImage> {
    let jpeg = generate_preview(path)?;
    let image = decode_jpeg(&jpeg)?;
    if let Some(db) = db {
        if let Err(error) = save_preview(db, path, &jpeg) {
            eprintln!("vidcraft: preview cache write failed: {error}");
        }
    }
    Some(image)
}

/// Draw ffmpegthumbs-style film perforations along both edges (a purely
/// decorative overlay, never stored in the cache).
fn decorate(mut image: egui::ColorImage, filmstrip: bool) -> egui::ColorImage {
    if filmstrip {
        draw_filmstrip(&mut image);
    }
    image
}

fn draw_filmstrip(image: &mut egui::ColorImage) {
    let (width, height) = (image.size[0], image.size[1]);
    // A hole roughly a sixteenth of the width, bounded like a real strip.
    let strip = (width / 16).clamp(4, 64);
    if width < strip * 4 || height < strip * 4 {
        return;
    }
    let pitch = strip * 2;
    let hole = egui::Color32::from_rgb(235, 235, 235);
    let base = egui::Color32::from_rgb(18, 18, 18);
    for y in 0..height {
        let phase = y % pitch;
        let color = if (strip / 2..strip / 2 + strip).contains(&phase) {
            hole
        } else {
            base
        };
        for x in 0..strip {
            image.pixels[y * width + x] = color;
            image.pixels[y * width + (width - 1 - x)] = color;
        }
    }
}

fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            media_types::EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(extension))
        })
}

#[cfg(test)]
#[path = "../../tests/ui/file_preview.rs"]
mod tests;
