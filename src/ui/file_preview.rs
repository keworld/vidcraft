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

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use egui::TextureHandle;
use rusqlite::{params, Connection, OptionalExtension};

use crate::library::media_types;

/// KDE thumbnail cache sizes, largest (best looking) first.
const THUMBNAIL_DIRS: [&str; 4] = ["large", "normal", "x-large", "xx-large"];
/// Width of a self-generated preview (the grid cell is smaller).
const PREVIEW_WIDTH: u32 = 256;
/// Where in the video the preview frame is taken.
const PREVIEW_SEEK_S: &str = "1.0";
/// How often the UI wakes while previews are being generated.
const PENDING_REPAINT: Duration = Duration::from_millis(100);
/// Stored previews cap (each is a few KB; the database is shared with the
/// storyboards, which have their own 2 GiB budget).
const MAX_PREVIEWS: i64 = 20_000;
/// Texture uploads per frame: a burst of finished previews must not stall
/// one frame (the rest arrive over the next frames).
const UPLOAD_BUDGET: usize = 8;

/// The file dialog's single preview.
#[derive(Default)]
pub struct FilePreview {
    path: Option<PathBuf>,
    textures: ThumbnailCache,
}

impl FilePreview {
    /// Draw the preview of the selected entry. Loading is cached and, when
    /// needed, generated in the background.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        entry: Option<&egui_file_dialog::DirectoryEntry>,
    ) {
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
        match self.textures.texture(ui.ctx(), path) {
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
    entries: HashMap<PathBuf, TextureHandle>,
    order: VecDeque<PathBuf>,
    capacity: usize,
    /// Files queued in the worker (one entry each).
    pending: HashSet<PathBuf>,
    /// Files with no preview anywhere: never retried in this session.
    failed: HashSet<PathBuf>,
    jobs: Option<Sender<PathBuf>>,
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
            order: VecDeque::new(),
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
    pub fn texture(&mut self, ctx: &egui::Context, path: &Path) -> Option<TextureHandle> {
        self.collect_results(ctx);
        if let Some(texture) = self.entries.get(path) {
            let texture = texture.clone();
            self.touch(path);
            return Some(texture);
        }
        if self.pending.contains(path) || self.failed.contains(path) {
            return None;
        }
        if path.is_file() {
            // Cache reads, JPEG/PNG decoding and ffmpeg all run in the
            // worker: the UI thread only uploads the finished image.
            self.enqueue(ctx, path);
        }
        None
    }

    fn enqueue(&mut self, ctx: &egui::Context, path: &Path) {
        if self.jobs.is_none() {
            let (job_tx, job_rx) = mpsc::channel::<PathBuf>();
            let (result_tx, result_rx) = mpsc::channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || preview_worker(job_rx, result_tx, ctx));
            self.jobs = Some(job_tx);
            self.results = result_rx;
        }
        if let Some(jobs) = &self.jobs {
            if jobs.send(path.to_path_buf()).is_ok() {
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

    fn insert(&mut self, path: PathBuf, texture: TextureHandle) {
        self.entries.insert(path.clone(), texture);
        self.touch(&path);
        while self.order.len() > self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
    }

    fn touch(&mut self, path: &Path) {
        if let Some(index) = self.order.iter().position(|entry| entry == path) {
            self.order.remove(index);
        }
        self.order.push_back(path.to_path_buf());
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

/// One cached image for `path`: Dolphin's PNG first, then our own JPEG.
fn load_cached_image(db: Option<&Connection>, path: &Path) -> Option<egui::ColorImage> {
    if let Some(png) = dolphin_thumbnail(path) {
        return decode_png(&png);
    }
    let jpeg = load_preview(db?, path)?;
    decode_jpeg(&jpeg)
}

/// A preview stored in the unified cache database.
fn load_preview(db: &Connection, path: &Path) -> Option<Vec<u8>> {
    let key = crate::file_id::key_for(path);
    let jpeg: Vec<u8> = db
        .query_row("SELECT jpeg FROM previews WHERE key = ?1", [&key], |row| {
            row.get(0)
        })
        .optional()
        .ok()??;
    let _ = db.execute(
        "UPDATE previews SET last_used = ?2 WHERE key = ?1",
        params![key, now_ms()],
    );
    Some(jpeg)
}

/// Store a preview, keeping the table bounded (oldest evicted first).
fn save_preview(db: &Connection, path: &Path, jpeg: &[u8]) -> Result<(), String> {
    let key = crate::file_id::key_for(path);
    db.execute(
        "INSERT INTO previews (key, jpeg, last_used) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET jpeg = excluded.jpeg,
                                       last_used = excluded.last_used",
        params![key, jpeg, now_ms()],
    )
    .map_err(|error| format!("store preview: {error}"))?;
    let count: i64 = db
        .query_row("SELECT COUNT(*) FROM previews", [], |row| row.get(0))
        .map_err(|error| format!("count previews: {error}"))?;
    if count > MAX_PREVIEWS {
        db.execute(
            "DELETE FROM previews WHERE key IN
                (SELECT key FROM previews ORDER BY last_used ASC LIMIT ?1)",
            [count - MAX_PREVIEWS],
        )
        .map_err(|error| format!("evict previews: {error}"))?;
    }
    Ok(())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// Background worker: decode one frame per requested file, store it, and
/// wake the UI.
fn preview_worker(jobs: Receiver<PathBuf>, results: Sender<PreviewResult>, ctx: egui::Context) {
    // One connection for this thread: SQLite serializes writers, the UI
    // thread never waits on preview I/O.
    let db = crate::cache::open_default();
    for path in jobs {
        let image = load_cached_image(db.as_ref(), &path).or_else(|| {
            if is_video(&path) {
                generate_and_store(db.as_ref(), &path)
            } else {
                None
            }
        });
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

/// ffmpeg arguments: one frame one second in, bounded to the preview width.
pub fn preview_args(path: &Path) -> Vec<String> {
    vec![
        "-nostdin".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-ss".to_string(),
        PREVIEW_SEEK_S.to_string(),
        "-i".to_string(),
        format!("file:{}", path.display()),
        "-frames:v".to_string(),
        "1".to_string(),
        "-vf".to_string(),
        format!("scale={PREVIEW_WIDTH}:{PREVIEW_WIDTH}:force_original_aspect_ratio=decrease"),
        "-c:v".to_string(),
        "mjpeg".to_string(),
        "-q:v".to_string(),
        "4".to_string(),
        "-f".to_string(),
        "image2pipe".to_string(),
        "pipe:1".to_string(),
    ]
}

/// Decode one frame with ffmpeg. A very short video has nothing at the seek
/// point, so it retries from the start.
fn generate_preview(path: &Path) -> Option<Vec<u8>> {
    let run = |seek_zero: bool| -> Option<Vec<u8>> {
        let args = if seek_zero {
            let mut args = preview_args(path);
            if let Some(index) = args.iter().position(|arg| arg == "-ss") {
                args[index + 1] = "0".to_string();
            }
            args
        } else {
            preview_args(path)
        };
        let output = std::process::Command::new("ffmpeg")
            .args(&args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        (!output.stdout.is_empty()).then_some(output.stdout)
    };
    run(false).or_else(|| run(true))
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

/// Dolphin's cached preview for `path`, if it exists and is fresh (its
/// `Thumb::MTime` matches the file).
pub fn dolphin_thumbnail(path: &Path) -> Option<Vec<u8>> {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
    let hash = md5_hex(thumbnail_uri(path).as_bytes());
    let modified = std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    for size in THUMBNAIL_DIRS {
        let candidate = cache
            .join("thumbnails")
            .join(size)
            .join(format!("{hash}.png"));
        let Ok(data) = std::fs::read(&candidate) else {
            continue;
        };
        if thumbnail_mtime(&data) == Some(modified) {
            return Some(data);
        }
    }
    None
}

/// KDE keys the thumbnail cache by the MD5 of the file URL.
fn thumbnail_uri(path: &Path) -> String {
    format!("file://{}", percent_encode(&path.to_string_lossy()))
}

/// QUrl-compatible enough for cache keys: keep the URL path characters,
/// percent-encode everything else (spaces, non-ASCII, ...).
fn percent_encode(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for byte in path.as_bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'.'
            | b'_'
            | b'~'
            | b'/'
            | b':'
            | b'!'
            | b'$'
            | b'&'
            | b'\''
            | b'('
            | b')'
            | b'*'
            | b'+'
            | b','
            | b';'
            | b'='
            | b'@' => encoded.push(*byte as char),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn md5_hex(data: &[u8]) -> String {
    format!("{:x}", md5::compute(data))
}

/// `Thumb::MTime` from the PNG tEXt chunks (keyword\0value).
fn thumbnail_mtime(data: &[u8]) -> Option<u64> {
    const MARKER: &[u8] = b"Thumb::MTime\x00";
    let start = data
        .windows(MARKER.len())
        .position(|window| window == MARKER)?
        + MARKER.len();
    let digits: String = data[start..]
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .map(|byte| *byte as char)
        .collect();
    digits.parse().ok()
}

/// Decode an 8-bit RGB/RGBA PNG into an egui image.
fn decode_png(data: &[u8]) -> Option<egui::ColorImage> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(data)).read_info().ok()?;
    let mut buffer = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buffer).ok()?;
    let size = [info.width as usize, info.height as usize];
    let pixels = &buffer[..info.buffer_size()];
    match info.color_type {
        png::ColorType::Rgba => Some(egui::ColorImage::from_rgba_unmultiplied(size, pixels)),
        png::ColorType::Rgb => {
            let mut rgba = Vec::with_capacity(size[0] * size[1] * 4);
            for pixel in pixels.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
            Some(egui::ColorImage::from_rgba_unmultiplied(size, &rgba))
        }
        _ => None,
    }
}

/// Decode an MJPEG frame into an egui image.
fn decode_jpeg(data: &[u8]) -> Option<egui::ColorImage> {
    let mut decoder = zune_jpeg::JpegDecoder::new(std::io::Cursor::new(data));
    let rgb = decoder.decode().ok()?;
    let info = decoder.info()?;
    let size = [info.width as usize, info.height as usize];
    let mut rgba = Vec::with_capacity(size[0] * size[1] * 4);
    for pixel in rgb.as_chunks::<3>().0 {
        rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(size, &rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_the_known_vectors() {
        // RFC 1321 and a real Dolphin cache entry (validated by filename).
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"file:///home/keworld/opencad_cursor/Unnamed-Sketch001.svg"),
            "908b6ca540b41d47b16879cc25449f95"
        );
    }

    #[test]
    fn urls_are_percent_encoded_like_qurl() {
        assert_eq!(
            thumbnail_uri(Path::new("/home/keworld/Videos/a.mp4")),
            "file:///home/keworld/Videos/a.mp4"
        );
        assert_eq!(
            thumbnail_uri(Path::new("/media/My Disk/tiếng việt.mp4")),
            "file:///media/My%20Disk/ti%E1%BA%BFng%20vi%E1%BB%87t.mp4"
        );
        // QUrl keeps sub-delimiters in a path; encoding them would miss.
        assert_eq!(
            thumbnail_uri(Path::new("/media/a (1),b&c.mp4")),
            "file:///media/a%20(1),b&c.mp4"
        );
    }

    #[test]
    fn mtime_is_read_from_the_png_text_chunk() {
        let data = b"\x89PNG....Thumb::URI\x00file:///x\x00Thumb::MTime\x001789048246\x00IEND";
        assert_eq!(thumbnail_mtime(data), Some(1_789_048_246));
        assert_eq!(thumbnail_mtime(b"no metadata"), None);
    }

    #[test]
    fn png_roundtrip_decodes_to_rgba() {
        let (width, height) = (2u32, 2u32);
        let pixels: Vec<u8> = (0..width * height)
            .flat_map(|i| [i as u8, 0, 0, 255])
            .collect();
        let mut encoded = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut encoded, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&pixels).unwrap();
        }
        let image = decode_png(&encoded).expect("decoded");
        assert_eq!(image.size, [width as usize, height as usize]);
        assert_eq!(image.pixels[0], egui::Color32::from_rgba_unmultiplied(0, 0, 0, 255));
    }

    #[test]
    fn self_generated_previews_are_bounded_and_seek() {
        let args = preview_args(Path::new("/media/movie.mp4"));
        assert!(args.windows(2).any(|pair| pair == ["-ss", "1.0"]));
        assert!(args.windows(2).any(|pair| pair
            == ["-vf", "scale=256:256:force_original_aspect_ratio=decrease"]));
        assert!(args.windows(2).any(|pair| pair == ["-c:v", "mjpeg"]));
        assert!(args.windows(2).any(|pair| pair == ["-frames:v", "1"]));
        assert_eq!(args.last().map(String::as_str), Some("pipe:1"));
    }

    /// Manual probe: real ffmpeg generation and the own-cache read path.
    /// Run: PV_PREVIEW_PROBE=<video> cargo test probe_generated_preview_roundtrip -- --ignored --nocapture
    #[test]
    #[ignore = "manual probe: needs PV_PREVIEW_PROBE=<video file>"]
    fn probe_generated_preview_roundtrip() {
        let path = PathBuf::from(std::env::var("PV_PREVIEW_PROBE").expect("set PV_PREVIEW_PROBE"));
        let started = std::time::Instant::now();
        let jpeg = generate_preview(&path).expect("ffmpeg produced a frame");
        let image = decode_jpeg(&jpeg).expect("frame decodes");
        eprintln!(
            "generated preview {}x{} ({} bytes) in {:?}",
            image.size[0],
            image.size[1],
            jpeg.len(),
            started.elapsed()
        );
        let dir =
            std::env::temp_dir().join(format!("vidcraft-preview-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = crate::cache::open(&dir.join("cache.db")).expect("cache");
        save_preview(&db, &path, &jpeg).expect("store preview");
        let started = std::time::Instant::now();
        let cached = decode_jpeg(&load_preview(&db, &path).expect("stored preview"))
            .expect("cached image");
        eprintln!(
            "cached preview {}x{} in {:?}",
            cached.size[0],
            cached.size[1],
            started.elapsed()
        );
        assert_eq!(cached.size, image.size);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn previews_are_stored_in_the_unified_database() {
        let dir =
            std::env::temp_dir().join(format!("vidcraft-preview-db-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = crate::cache::open(&dir.join("cache.db")).expect("cache");
        let media = Path::new("/media/a.mp4");
        assert!(load_preview(&db, media).is_none());
        let jpeg = [0xff, 0xd8, 1, 2, 0xff, 0xd9];
        save_preview(&db, media, &jpeg).unwrap();
        assert_eq!(load_preview(&db, media), Some(jpeg.to_vec()));
        // Keyed by the media identity: another path is a miss.
        assert!(load_preview(&db, Path::new("/media/b.mp4")).is_none());
        // The same database also holds the storyboard tables.
        let count: i64 = db
            .query_row("SELECT COUNT(*) FROM storyboards", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
