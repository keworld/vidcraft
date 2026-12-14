//! Hover thumbnails on the seek bar (spec SB-07 / 4.4).
//!
//! A separate headless libmpv instance runs on a worker thread with the image
//! video output, so decoding a preview never touches playback. Frames are
//! cached as raw RGBA on disk (LRU by access time, 500 MB by default) keyed by
//! file identity and time bucket, and uploaded to egui textures on demand.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use crate::file_id;
use crate::player::mpv;

/// Approximate number of thumbnails per video (spec: 100-200).
pub const BUCKETS_PER_VIDEO: u64 = 150;
/// Thumbnail width in pixels; the height keeps the aspect ratio. Wider than
/// the 240 px tooltip display because the same image is upscaled over the
/// whole video surface while scrubbing.
pub const THUMB_WIDTH: u32 = 480;
/// Default disk cache size in megabytes (spec 4.4).
pub const DEFAULT_CACHE_MB: u64 = 500;
/// egui textures kept in memory.
const TEXTURE_CACHE_LIMIT: usize = 48;

/// Time bucket of a position: one thumbnail per bucket, ~150 per video.
pub fn bucket_for(time: f64, duration: f64) -> u64 {
    if !time.is_finite() || !duration.is_finite() || duration <= 0.0 {
        return 0;
    }
    let bucket = (time.max(0.0) / duration * BUCKETS_PER_VIDEO as f64).floor() as u64;
    bucket.min(BUCKETS_PER_VIDEO - 1)
}

/// Representative time of a bucket (its middle).
pub fn bucket_time(bucket: u64, duration: f64) -> f64 {
    if !duration.is_finite() || duration <= 0.0 {
        return 0.0;
    }
    (bucket as f64 + 0.5) / BUCKETS_PER_VIDEO as f64 * duration
}

/// Cache key of one thumbnail: file identity + bucket.
pub fn cache_key(path: &Path, bucket: u64) -> String {
    format!("{}-{bucket:03}", file_id::key_for(path))
}

/// Cache root: `$XDG_CACHE_HOME/VidCraft/thumbnails` or `~/.cache/...`.
pub fn cache_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("VidCraft").join("thumbnails");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".cache")
            .join("VidCraft")
            .join("thumbnails");
    }
    std::env::temp_dir().join("VidCraft-thumbnails")
}

/// One decoded thumbnail.
#[derive(Debug, Clone, PartialEq)]
pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

const MAGIC: &[u8; 4] = b"VCT1";

impl Thumbnail {
    /// `VCT1` + width + height (little-endian u32) + RGBA rows.
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(12 + self.rgba.len());
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&self.width.to_le_bytes());
        bytes.extend_from_slice(&self.height.to_le_bytes());
        bytes.extend_from_slice(&self.rgba);
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 12 || &bytes[..4] != MAGIC {
            return None;
        }
        let width = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
        let height = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
        let rgba = bytes[12..].to_vec();
        if rgba.len() != width as usize * height as usize * 4 {
            return None;
        }
        Some(Self {
            width,
            height,
            rgba,
        })
    }
}

/// Raw-RGBA disk cache with LRU eviction by access time (mtime is refreshed on
/// every read).
#[derive(Debug)]
pub struct DiskCache {
    root: PathBuf,
    max_bytes: u64,
    total: u64,
}

impl DiskCache {
    pub fn new(root: PathBuf, max_bytes: u64) -> Self {
        let total = scan_total(&root);
        Self {
            root,
            max_bytes: max_bytes.max(1),
            total,
        }
    }

    fn path_of(&self, key: &str) -> PathBuf {
        self.root.join(format!("{key}.rgba"))
    }

    pub fn load(&mut self, key: &str) -> Option<Thumbnail> {
        let path = self.path_of(key);
        let bytes = fs::read(&path).ok()?;
        let thumbnail = Thumbnail::decode(&bytes)?;
        // Access time = mtime, so eviction is least-recently-used.
        let _ = fs::File::open(&path)
            .and_then(|file| file.set_modified(SystemTime::now()));
        Some(thumbnail)
    }

    pub fn store(&mut self, key: &str, thumbnail: &Thumbnail) {
        let path = self.path_of(key);
        if fs::create_dir_all(&self.root).is_err() {
            return;
        }
        let temp = path.with_extension("tmp");
        if fs::write(&temp, thumbnail.encode()).is_err() {
            return;
        }
        let old = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
        if fs::rename(&temp, &path).is_err() {
            let _ = fs::remove_file(&temp);
            return;
        }
        self.total = self.total.saturating_sub(old) + thumbnail.encode().len() as u64;
        self.evict();
    }

    fn evict(&mut self) {
        if self.total <= self.max_bytes {
            return;
        }
        let mut entries: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
        if let Ok(dir) = fs::read_dir(&self.root) {
            for entry in dir.flatten() {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("rgba") {
                    continue;
                }
                if let Ok(meta) = entry.metadata() {
                    let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    entries.push((modified, meta.len(), path));
                }
            }
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
        for (_, size, path) in entries {
            if self.total <= self.max_bytes {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                self.total = self.total.saturating_sub(size);
            }
        }
    }
}

fn scan_total(root: &Path) -> u64 {
    let Ok(dir) = fs::read_dir(root) else {
        return 0;
    };
    dir.flatten()
        .filter_map(|entry| entry.metadata().ok().map(|meta| meta.len()))
        .sum()
}

/// Newest `NNNNNNNN.png` in `dir` with an index above `after`.
fn newest_png(dir: &Path, after: u64) -> Option<(u64, PathBuf)> {
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("png") {
            continue;
        }
        let Some(index) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| stem.parse::<u64>().ok())
        else {
            continue;
        };
        if index > after && best.as_ref().is_none_or(|(seen, _)| index > *seen) {
            best = Some((index, path));
        }
    }
    best
}

/// One thumbnail request (latest wins in the worker).
#[derive(Debug, Clone, PartialEq)]
struct Request {
    key: String,
    path: String,
    time: f64,
}

enum Command {
    Request(Request),
    Shutdown,
}

struct Generated {
    key: String,
    thumbnail: Option<Thumbnail>,
}

/// UI-side thumbnail service: lazy worker, texture cache and request dedup.
pub struct ThumbnailService {
    commands: Sender<Command>,
    command_rx: Option<Receiver<Command>>,
    result_tx: Sender<Generated>,
    results: Receiver<Generated>,
    worker: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    textures: HashMap<String, egui::TextureHandle>,
    order: VecDeque<String>,
    inflight: HashMap<String, Instant>,
    failed: HashSet<String>,
    cache_root: PathBuf,
    cache_bytes: u64,
}

impl ThumbnailService {
    pub fn new(cache_bytes: u64) -> Self {
        let (commands, command_rx) = mpsc::channel();
        let (result_tx, results) = mpsc::channel();
        Self {
            commands,
            command_rx: Some(command_rx),
            result_tx,
            results,
            worker: None,
            stop: Arc::new(AtomicBool::new(false)),
            textures: HashMap::new(),
            order: VecDeque::new(),
            inflight: HashMap::new(),
            failed: HashSet::new(),
            cache_root: cache_root(),
            cache_bytes,
        }
    }

    fn ensure_worker(&mut self, ctx: &egui::Context) {
        if self.worker.is_some() {
            return;
        }
        let Some(command_rx) = self.command_rx.take() else {
            return;
        };
        let result_tx = self.result_tx.clone();
        let stop = self.stop.clone();
        let ctx = ctx.clone();
        let root = self.cache_root.clone();
        let bytes = self.cache_bytes;
        self.worker = Some(thread::spawn(move || {
            worker(ctx, root, bytes, command_rx, result_tx, stop)
        }));
    }

    /// Texture for the thumbnail covering `time`, requesting it if needed.
    pub fn texture_for(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        time: f64,
        duration: f64,
    ) -> Option<egui::TextureHandle> {
        let bucket = bucket_for(time, duration);
        let key = cache_key(path, bucket);
        if let Some(texture) = self.textures.get(&key) {
            let texture = texture.clone();
            self.touch(&key);
            return Some(texture);
        }
        // A request that never answered (its target was superseded in the
        // worker) must not block this bucket forever.
        let now = Instant::now();
        if let Some(sent) = self.inflight.get(&key) {
            if now.duration_since(*sent) < Duration::from_millis(500) {
                return None;
            }
            self.inflight.remove(&key);
        }
        if !self.failed.contains(&key) {
            self.ensure_worker(ctx);
            let request = Request {
                key: key.clone(),
                path: path.to_string_lossy().into_owned(),
                // Decode the exact requested time; the bucket key only decides
                // how many images a video keeps. The first visit of a bucket
                // therefore shows exactly the same frame as the video preview.
                time: if time.is_finite() {
                    time
                } else {
                    bucket_time(bucket, duration)
                },
            };
            if self.commands.send(Command::Request(request)).is_ok() {
                self.inflight.insert(key, now);
            }
        }
        None
    }

    fn touch(&mut self, key: &str) {
        if let Some(index) = self.order.iter().position(|entry| entry == key) {
            self.order.remove(index);
        }
        self.order.push_back(key.to_string());
    }

    /// Take freshly decoded thumbnails and upload them as textures.
    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(result) = self.results.try_recv() {
            self.inflight.remove(&result.key);
            let Some(thumbnail) = result.thumbnail else {
                self.failed.insert(result.key);
                continue;
            };
            let image = egui::ColorImage::from_rgba_unmultiplied(
                [thumbnail.width as usize, thumbnail.height as usize],
                &thumbnail.rgba,
            );
            let texture = ctx.load_texture(
                format!("seek-thumb-{}", result.key),
                image,
                egui::TextureOptions::LINEAR,
            );
            if self.textures.insert(result.key.clone(), texture).is_none() {
                self.order.push_back(result.key.clone());
            } else {
                self.touch(&result.key);
            }
            while self.order.len() > TEXTURE_CACHE_LIMIT {
                if let Some(oldest) = self.order.pop_front() {
                    self.textures.remove(&oldest);
                }
            }
        }
    }
}

impl Drop for ThumbnailService {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.commands.send(Command::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn wait_for_event(handle: *mut std::ffi::c_void, wanted: i32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(event) = mpv::wait_event(handle, 0.02) {
            if event.event_id == wanted {
                return true;
            }
        }
    }
    false
}

/// Background decoder: its own paused libmpv instance with the image output.
fn worker(
    ctx: egui::Context,
    cache_root: PathBuf,
    cache_bytes: u64,
    commands: Receiver<Command>,
    results: Sender<Generated>,
    stop: Arc<AtomicBool>,
) {
    let frame_dir = cache_root.join("frames");
    let _ = fs::create_dir_all(&frame_dir);
    let outdir = frame_dir.to_string_lossy().into_owned();
    let handle = mpv::create();
    if handle.is_null() {
        return;
    }
    let scale = format!("scale={THUMB_WIDTH}:-2");
    let options = [
        ("config", "no"),
        ("vo", "image"),
        ("vo-image-outdir", outdir.as_str()),
        ("vo-image-format", "png"),
        ("vf", scale.as_str()),
        ("audio", "no"),
        ("sub", "no"),
        ("osc", "no"),
        ("osd-level", "0"),
        ("input-default-bindings", "no"),
        ("input-vo-keyboard", "no"),
        ("pause", "yes"),
        ("keep-open", "yes"),
        ("idle", "yes"),
        ("hr-seek", "yes"),
        ("hwdec", "no"),
    ];
    for (name, value) in options {
        let _ = mpv::set_option_string(handle, name, value);
    }
    if mpv::initialize(handle) < 0 {
        mpv::destroy(handle);
        return;
    }
    let _ = mpv::request_event(handle, mpv::MPV_EVENT_FILE_LOADED, 1);
    let _ = mpv::request_event(handle, mpv::MPV_EVENT_PLAYBACK_RESTART, 1);
    let mut cache = DiskCache::new(cache_root, cache_bytes);
    let mut loaded: Option<String> = None;
    let mut last_image = 0u64;

    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let Ok(command) = commands.recv() else {
            break;
        };
        let mut request = match command {
            Command::Shutdown => break,
            Command::Request(request) => request,
        };
        // Latest wins: stale requests queued behind this one are dropped.
        loop {
            match commands.try_recv() {
                Ok(Command::Request(newer)) => request = newer,
                Ok(Command::Shutdown) => {
                    stop.store(true, Ordering::Relaxed);
                }
                Err(_) => break,
            }
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if let Some(thumbnail) = cache.load(&request.key) {
            let _ = results.send(Generated {
                key: request.key,
                thumbnail: Some(thumbnail),
            });
            ctx.request_repaint();
            continue;
        }
        if loaded.as_deref() != Some(request.path.as_str()) {
            let _ = fs::remove_dir_all(&frame_dir);
            let _ = fs::create_dir_all(&frame_dir);
            last_image = 0;
            if mpv::command(handle, &["loadfile", request.path.as_str(), "replace"]) < 0 {
                continue;
            }
            if !wait_for_event(handle, mpv::MPV_EVENT_FILE_LOADED, Duration::from_secs(5)) {
                continue;
            }
            loaded = Some(request.path.clone());
        }
        let time = format!("{:.3}", request.time);
        // Frames already present belong to the load/previous seek.
        let after = newest_png(&frame_dir, 0)
            .map(|(index, _)| index)
            .unwrap_or(0)
            .max(last_image);
        // Keyframe seek: this is a preview, immediacy beats the exact frame
        // (the final seek on release is exact).
        if mpv::command(handle, &["seek", time.as_str(), "absolute+keyframes"]) < 0 {
            continue;
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut image_path = None;
        while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
            if let Some((index, path)) = newest_png(&frame_dir, after) {
                // The image output writes the file as it goes: only take it
                // once its size has stopped changing.
                let size = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                if size > 0 {
                    thread::sleep(Duration::from_millis(20));
                    if fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0) == size {
                        last_image = index;
                        image_path = Some(path);
                        break;
                    }
                }
            }
            let _ = mpv::wait_event(handle, 0.01);
        }
        let generated = image_path.and_then(|path| {
            let decoded = image::open(&path).ok().map(|image| {
                let rgba = image.to_rgba8();
                Thumbnail {
                    width: rgba.width(),
                    height: rgba.height(),
                    rgba: rgba.into_raw(),
                }
            });
            let _ = fs::remove_file(&path);
            decoded
        });
        if let Some(thumbnail) = &generated {
            cache.store(&request.key, thumbnail);
        }
        let _ = results.send(Generated {
            key: request.key,
            thumbnail: generated,
        });
        ctx.request_repaint();
    }
    mpv::destroy(handle);
    let _ = fs::remove_dir_all(&frame_dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vidcraft-thumb-test-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn thumbnails_roundtrip_through_bytes() {
        let thumbnail = Thumbnail {
            width: 2,
            height: 1,
            rgba: vec![1, 2, 3, 4, 5, 6, 7, 8],
        };
        assert_eq!(Thumbnail::decode(&thumbnail.encode()), Some(thumbnail));
        assert_eq!(Thumbnail::decode(b"nope"), None);
        // A truncated payload is rejected.
        let mut bytes = Thumbnail {
            width: 2,
            height: 2,
            rgba: vec![0; 16],
        }
        .encode();
        bytes.pop();
        assert_eq!(Thumbnail::decode(&bytes), None);
    }

    #[test]
    fn bucket_mapping_spreads_over_the_video() {
        assert_eq!(bucket_for(0.0, 100.0), 0);
        assert_eq!(bucket_for(50.0, 100.0), 75);
        assert_eq!(bucket_for(100.0, 100.0), BUCKETS_PER_VIDEO - 1);
        assert_eq!(bucket_for(-5.0, 100.0), 0);
        assert_eq!(bucket_for(10.0, 0.0), 0);
        assert_eq!(bucket_for(f64::NAN, 100.0), 0);
        let time = bucket_time(75, 100.0);
        assert_eq!(bucket_for(time, 100.0), 75);
    }

    #[test]
    fn cache_key_depends_on_file_and_bucket() {
        let file = std::env::temp_dir().join("thumbnail-key.mkv");
        assert_ne!(cache_key(&file, 1), cache_key(&file, 2));
        assert_eq!(cache_key(&file, 1), cache_key(&file, 1));
    }

    #[test]
    fn disk_cache_roundtrip_and_lru_eviction() {
        let dir = temp_dir("cache");
        let thumbnail = Thumbnail {
            width: 1,
            height: 1,
            rgba: vec![9, 8, 7, 6],
        };
        let entry_size = thumbnail.encode().len() as u64;
        // Room for two entries.
        let mut cache = DiskCache::new(dir.clone(), entry_size * 2);
        cache.store("a", &thumbnail);
        cache.store("b", &thumbnail);
        assert_eq!(cache.load("a"), Some(thumbnail.clone()));
        // Make "a" the oldest on disk, then a third entry must evict it.
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
        fs::File::open(dir.join("a.rgba"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        cache.store("c", &thumbnail);
        assert_eq!(cache.load("a"), None, "least recently used is evicted");
        assert!(cache.load("b").is_some());
        assert!(cache.load("c").is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn newest_png_picks_the_highest_new_index() {
        let dir = temp_dir("frames");
        for name in ["00000001.png", "00000005.png", "00000003.png", "junk.png"] {
            fs::write(dir.join(name), b"x").unwrap();
        }
        assert_eq!(
            newest_png(&dir, 0).map(|(index, _)| index),
            Some(5)
        );
        assert_eq!(newest_png(&dir, 5), None);
        assert_eq!(
            newest_png(&dir, 2).map(|(index, _)| index),
            Some(5)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "manual probe: needs PV_THUMB_PROBE=<media file>"]
    fn probe_worker_generates_a_thumbnail() {
        let path = std::env::var("PV_THUMB_PROBE").expect("set PV_THUMB_PROBE");
        let dir = temp_dir("worker");
        let (command_tx, command_rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = stop.clone();
        let cache = dir.clone();
        let handle = thread::spawn(move || {
            worker(
                egui::Context::default(),
                cache,
                50 * 1024 * 1024,
                command_rx,
                result_tx,
                stop_worker,
            )
        });
        command_tx
            .send(Command::Request(Request {
                key: "probe".to_string(),
                path,
                time: 2.0,
            }))
            .unwrap();
        let generated = result_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let thumbnail = generated.thumbnail.expect("a thumbnail is decoded");
        assert!(thumbnail.width <= THUMB_WIDTH);
        assert_eq!(
            thumbnail.rgba.len(),
            thumbnail.width as usize * thumbnail.height as usize * 4
        );
        stop.store(true, Ordering::Relaxed);
        let _ = command_tx.send(Command::Shutdown);
        let _ = handle.join();
        let _ = fs::remove_dir_all(&dir);
    }
}
