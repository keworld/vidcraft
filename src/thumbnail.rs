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
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use crate::file_id;
use crate::player::mpv;

/// Approximate number of thumbnails per video (spec: 100-200 per hover
/// density; higher here because they are preloaded for smooth hovering).
pub const BUCKETS_PER_VIDEO: u64 = 400;
/// Thumbnail width in pixels; the height keeps the aspect ratio. Small on
/// purpose: 400 preloaded textures stay cheap to upload to the GPU.
pub const THUMB_WIDTH: u32 = 160;
/// Default disk cache size in megabytes (spec 4.4).
pub const DEFAULT_CACHE_MB: u64 = 500;
/// egui textures kept in memory: a whole preloaded video plus recent
/// quarter-second hover images.
const TEXTURE_CACHE_LIMIT: usize = 768;
/// Decode workers: two parallel libmpv instances (user request).
const WORKERS: usize = 2;

/// Time bucket of a position: one thumbnail per bucket.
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

/// Cache key of one thumbnail: file identity + bucket layout + bucket.
pub fn cache_key(path: &Path, bucket: u64) -> String {
    format!(
        "{}-{BUCKETS_PER_VIDEO}-{bucket:03}",
        file_id::key_for(path)
    )
}

/// Fine cache key for an accurate hover image: one entry per quarter second
/// (the image itself is decoded at the exact requested time).
pub fn precise_cache_key(path: &Path, time: f64) -> String {
    let quarter = if time.is_finite() {
        (time.max(0.0) * 4.0).floor() as u64
    } else {
        0
    };
    format!("{}-q{quarter:06}", file_id::key_for(path))
}

/// Marker of the native-resolution (held) overlay images.
pub const HD_KEY_MARKER: &str = "-hd-q";

/// Cache key of a native-resolution overlay image (memory only).
pub fn hd_cache_key(path: &Path, time: f64) -> String {
    let quarter = if time.is_finite() {
        (time.max(0.0) * 4.0).floor() as u64
    } else {
        0
    };
    format!("{}{HD_KEY_MARKER}{quarter:06}", file_id::key_for(path))
}

/// Sparse-to-dense bucket order for preloading: 0, N-1, N/2, N/4, 3N/4, ...
/// so a rough image of the whole video is available early and it gets denser
/// as the preload continues.
pub fn sparse_order(count: usize) -> Vec<usize> {
    let mut order = Vec::with_capacity(count);
    if count == 0 {
        return order;
    }
    let mut seen = vec![false; count];
    let mut stride = count;
    loop {
        for index in (0..count).step_by(stride) {
            if !seen[index] {
                seen[index] = true;
                order.push(index);
            }
        }
        if stride == 1 {
            break;
        }
        stride = (stride / 2).max(1);
    }
    order
}

/// Preload order that serves the user first: a dense window around `focus`
/// (the playback position) is decoded before the sparse-to-dense rest, so
/// hovering near where the user is gives cache hits immediately.
pub fn preload_order(count: usize, focus: Option<usize>, local: usize) -> Vec<usize> {
    let sparse = sparse_order(count);
    let Some(focus) = focus.filter(|focus| *focus < count) else {
        return sparse;
    };
    let half = local / 2;
    let low = focus.saturating_sub(half);
    let high = (focus + (local.saturating_sub(1 + half))).min(count - 1);
    let mut order: Vec<usize> = (low..=high).collect();
    order.extend(sparse.into_iter().filter(|index| *index < low || *index > high));
    order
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
    /// Position of the decoded frame, when known. A keyframe preview may land
    /// before the requested time, so this - not the request - is the truth.
    pub time: Option<f64>,
}

const MAGIC_V1: &[u8; 4] = b"VCT1";
const MAGIC_V2: &[u8; 4] = b"VCT2";

impl Thumbnail {
    /// `VCT2` + time + width + height (little-endian) + RGBA rows.
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(20 + self.rgba.len());
        bytes.extend_from_slice(MAGIC_V2);
        bytes.extend_from_slice(&self.time.unwrap_or(f64::NAN).to_le_bytes());
        bytes.extend_from_slice(&self.width.to_le_bytes());
        bytes.extend_from_slice(&self.height.to_le_bytes());
        bytes.extend_from_slice(&self.rgba);
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (time, width_at) = if bytes.len() >= 20 && &bytes[..4] == MAGIC_V2 {
            let time = f64::from_le_bytes(bytes[4..12].try_into().ok()?);
            (time.is_finite().then_some(time), 12)
        } else if bytes.len() >= 12 && &bytes[..4] == MAGIC_V1 {
            // Legacy entry written before the frame time was stored.
            (None, 4)
        } else {
            return None;
        };
        let width = u32::from_le_bytes(bytes[width_at..width_at + 4].try_into().ok()?);
        let height = u32::from_le_bytes(bytes[width_at + 4..width_at + 8].try_into().ok()?);
        let rgba = bytes[width_at + 8..].to_vec();
        if rgba.len() != width as usize * height as usize * 4 {
            return None;
        }
        Some(Self {
            width,
            height,
            rgba,
            time,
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

/// Move the given keys to the front of the preload backlog, keeping the
/// requested priority order. Unknown keys are ignored.
fn boost_preload(preload: &mut VecDeque<Request>, list: Vec<Request>) {
    for request in list.into_iter().rev() {
        if let Some(position) = preload.iter().position(|queued| queued.key == request.key) {
            if let Some(queued) = preload.remove(position) {
                preload.push_front(queued);
            }
        }
    }
}

/// Newest numbered image (`NNNNNNNN.png|jpg`) in `dir` with an index above
/// `after`.
/// Cheap fingerprint of a frame (length + sampled bytes) used to detect that
/// the video output has produced a new frame: `time-pos` updates before the
/// rendered frame does, so an immediate screenshot can be the previous one.
pub fn frame_signature(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ data.len() as u64;
    let mut feed = |slice: &[u8]| {
        for byte in slice {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    const CHUNK: usize = 4096;
    if data.len() <= CHUNK * 3 {
        feed(data);
    } else {
        feed(&data[..CHUNK]);
        let middle = data.len() / 2 - CHUNK / 2;
        feed(&data[middle..middle + CHUNK]);
        feed(&data[data.len() - CHUNK..]);
    }
    hash
}

/// Convert mpv `screenshot-raw` pixel data (`bgr0`, `bgra`, `rgba`, `rgb0`,
/// `argb`) to RGBA, honoring the row stride.
pub fn raw_to_rgba(
    format: &str,
    data: &[u8],
    width: u32,
    height: u32,
    stride: usize,
) -> Option<Vec<u8>> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 {
        return None;
    }
    let row = stride.max(w * 4);
    if data.len() < row.checked_mul(h)? {
        return None;
    }
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let line = &data[y * row..y * row + w * 4];
        let (pixels, _) = line.as_chunks::<4>();
        for pixel in pixels {
            match format {
                "bgr0" => out.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]),
                "rgb0" => out.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]),
                "bgra" => out.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]),
                "rgba" => out.extend_from_slice(pixel),
                "argb" => out.extend_from_slice(&[pixel[1], pixel[2], pixel[3], pixel[0]]),
                _ => return None,
            }
        }
    }
    Some(out)
}


/// One thumbnail request (latest wins in the worker).
#[derive(Debug, Clone, PartialEq)]
struct Request {
    key: String,
    path: String,
    time: f64,
    /// Exact decode (interactive hover) vs keyframe (background preload).
    exact: bool,
    /// Native-resolution overlay image (held drag): memory only, no scaling.
    hd: bool,
    /// Background preload work (throttled so it cannot starve playback).
    background: bool,
    /// Time bucket the image belongs to (cache key).
    bucket: u64,
}

enum Command {
    Request(Request),
    /// Replace the background preload backlog (sparse-to-dense order).
    Preload(Vec<Request>),
    /// Move these keys to the front of the preload backlog (hover area).
    Boost(Vec<Request>),
    Shutdown,
}

struct Generated {
    key: String,
    /// Actual time of the decoded frame (what the tooltip can claim).
    time: f64,
    bucket: u64,
    thumbnail: Option<Thumbnail>,
}

/// One available thumbnail texture plus the time it represents.
#[derive(Clone)]
pub struct ThumbnailHit {
    pub time: f64,
    /// Time bucket of the image (for validity checks against the cursor).
    pub bucket: u64,
    /// True for a quarter-second exact image, false for the bucket fallback.
    pub precise: bool,
    pub texture: egui::TextureHandle,
}

/// One texture kept in memory with its time.
#[derive(Clone)]
struct CachedTexture {
    time: f64,
    bucket: u64,
    texture: egui::TextureHandle,
}

/// Work shared by the decode workers. A key can be claimed by exactly one
/// worker, so the two decoders never decode the same frame twice.
#[derive(Debug, Default)]
struct WorkQueue {
    /// Background backlog (sparse-to-dense / boosted order).
    preload: VecDeque<Request>,
    /// Newest interactive request (latest wins).
    interactive: Option<Request>,
    /// Newest native-resolution request: highest priority (the user is
    /// holding still waiting for it), kept apart so a hover request cannot
    /// overwrite it.
    hd: Option<Request>,
    /// Keys currently being decoded.
    claimed: HashSet<String>,
    /// Keys already decoded in this session.
    done: HashSet<String>,
    /// Workers must exit.
    stop: bool,
}

impl WorkQueue {
    /// Next request to decode, claimed for this worker only. Duplicates (same
    /// key already decoded or in progress elsewhere) are dropped.
    fn claim(&mut self) -> Option<Request> {
        loop {
            let request = self
                .hd
                .take()
                .or_else(|| self.interactive.take())
                .or_else(|| self.preload.pop_front())?;
            if self.done.contains(&request.key) || self.claimed.contains(&request.key) {
                continue;
            }
            self.claimed.insert(request.key.clone());
            return Some(request);
        }
    }

    fn complete(&mut self, key: &str, decoded: bool) {
        self.claimed.remove(key);
        if decoded {
            self.done.insert(key.to_string());
        }
    }

    /// Replace the backlog (new file or layout) and forget decoded keys.
    fn replace_preload(&mut self, list: Vec<Request>) {
        self.preload = list.into();
        if !self.preload.is_empty() {
            self.done.clear();
        }
    }

    /// Move the hover neighborhood to the front, keeping priority order.
    fn boost(&mut self, list: Vec<Request>) {
        for request in list.into_iter().rev() {
            if let Some(position) = self
                .preload
                .iter()
                .position(|queued| queued.key == request.key)
            {
                if let Some(queued) = self.preload.remove(position) {
                    self.preload.push_front(queued);
                }
            }
        }
    }
}

/// UI-side thumbnail service: two lazy decode workers, texture cache and
/// request dedup.
pub struct ThumbnailService {
    shared: Arc<(Mutex<WorkQueue>, Condvar)>,
    result_tx: Sender<Generated>,
    results: Receiver<Generated>,
    workers: Vec<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    textures: HashMap<String, CachedTexture>,
    order: VecDeque<String>,
    inflight: HashMap<String, Instant>,
    failed: HashSet<String>,
    cache_root: PathBuf,
    cache_bytes: u64,
}

impl ThumbnailService {
    pub fn new(cache_bytes: u64) -> Self {
        let (result_tx, results) = mpsc::channel();
        Self {
            shared: Arc::new((Mutex::new(WorkQueue::default()), Condvar::new())),
            result_tx,
            results,
            workers: Vec::new(),
            stop: Arc::new(AtomicBool::new(false)),
            textures: HashMap::new(),
            order: VecDeque::new(),
            inflight: HashMap::new(),
            failed: HashSet::new(),
            cache_root: cache_root(),
            cache_bytes,
        }
    }

    /// Start the decode workers on first use.
    fn ensure_workers(&mut self, ctx: &egui::Context) {
        if !self.workers.is_empty() {
            return;
        }
        let cache = Arc::new(Mutex::new(DiskCache::new(
            self.cache_root.clone(),
            self.cache_bytes,
        )));
        for index in 0..WORKERS {
            let shared = self.shared.clone();
            let cache = cache.clone();
            let results = self.result_tx.clone();
            let stop = self.stop.clone();
            let ctx = ctx.clone();
            let _ = index;
            self.workers.push(thread::spawn(move || {
                worker(ctx, shared, cache, results, stop)
            }));
        }
    }

    /// Update the shared queue under its lock and wake the workers.
    fn push(&self, update: impl FnOnce(&mut WorkQueue)) {
        let (lock, condvar) = &*self.shared;
        if let Ok(mut work) = lock.lock() {
            update(&mut work);
            condvar.notify_all();
        }
    }

    /// Queue the whole video for preloading: first a dense window around the
    /// playback position, then sparse-to-dense, so a rough image of any
    /// position exists early and hovering near the user hits the cache.
    /// Replaces any previous backlog (a new file cancels the old one).
    pub fn preload(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        duration: f64,
        position: f64,
    ) {
        if !duration.is_finite() || duration <= 0.0 {
            return;
        }
        self.ensure_workers(ctx);
        let path_text = path.to_string_lossy().into_owned();
        let focus = Some(bucket_for(position, duration) as usize);
        let requests: Vec<Request> = preload_order(BUCKETS_PER_VIDEO as usize, focus, 24)
            .into_iter()
            .map(|index| {
                let bucket = index as u64;
                Request {
                    key: cache_key(path, bucket),
                    path: path_text.clone(),
                    time: bucket_time(bucket, duration),
                    exact: false,
                    hd: false,
                    background: true,
                    bucket,
                }
            })
            .collect();
        self.push(|work| work.replace_preload(requests));
    }

    /// Drop the background backlog (file changed or closed).
    pub fn clear_preload(&mut self) {
        if !self.workers.is_empty() {
            self.push(|work| work.replace_preload(Vec::new()));
        }
    }

    /// Move the neighborhood of `bucket` to the front of the preload backlog
    /// so the area being hovered gets its images first.
    pub fn boost_around(&mut self, path: &Path, duration: f64, bucket: u64, radius: u64) {
        if self.workers.is_empty() || !duration.is_finite() || duration <= 0.0 {
            return;
        }
        let path_text = path.to_string_lossy().into_owned();
        let low = bucket.saturating_sub(radius);
        let high = (bucket + radius).min(BUCKETS_PER_VIDEO - 1);
        let requests: Vec<Request> = (low..=high)
            .map(|index| Request {
                key: cache_key(path, index),
                path: path_text.clone(),
                time: bucket_time(index, duration),
                exact: false,
                hd: false,
                background: true,
                bucket: index,
            })
            .collect();
        self.push(|work| work.boost(requests));
    }

    /// Texture for the thumbnail covering `time`.
    ///
    /// The preloaded bucket image is returned immediately when present; an
    /// exact image is only requested when `want_precise` is set (the cursor
    /// has settled), so continuous movement never starves the preload or the
    /// decoder. A missing bucket image is requested at keyframe speed.
    pub fn texture_for(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        time: f64,
        duration: f64,
        want_precise: bool,
    ) -> Option<ThumbnailHit> {
        let precise = precise_cache_key(path, time);
        if let Some(cached) = self.textures.get(&precise) {
            let hit = ThumbnailHit {
                time: cached.time,
                bucket: cached.bucket,
                precise: true,
                texture: cached.texture.clone(),
            };
            self.touch(&precise);
            return Some(hit);
        }
        let bucket = bucket_for(time, duration);
        let bucket_key = cache_key(path, bucket);
        let fallback = self.textures.get(&bucket_key).map(|cached| ThumbnailHit {
            time: cached.time,
            bucket,
            precise: false,
            texture: cached.texture.clone(),
        });
        if fallback.is_some() {
            self.touch(&bucket_key);
        } else {
            self.request_thumbnail(ctx, bucket_key, path, time, false, false, bucket);
        }
        if want_precise {
            self.request_thumbnail(ctx, precise, path, time, true, false, bucket);
        }
        fallback
    }

    /// Queue one decode request unless it is already running or failed.
    #[allow(clippy::too_many_arguments)]
    fn request_thumbnail(
        &mut self,
        ctx: &egui::Context,
        key: String,
        path: &Path,
        time: f64,
        exact: bool,
        hd: bool,
        bucket: u64,
    ) {
        let now = Instant::now();
        // A request that never answered (its target was superseded) must not
        // block this key forever. Native-resolution images are slow to decode,
        // so they get a much longer grace period.
        let timeout = if hd {
            Duration::from_secs(5)
        } else {
            Duration::from_millis(500)
        };
        if let Some(sent) = self.inflight.get(&key) {
            if now.duration_since(*sent) < timeout {
                return;
            }
            self.inflight.remove(&key);
        }
        if self.failed.contains(&key) {
            return;
        }
        self.ensure_workers(ctx);
        let request = Request {
            key: key.clone(),
            path: path.to_string_lossy().into_owned(),
            time: if time.is_finite() { time } else { 0.0 },
            exact,
            hd,
            background: false,
            bucket,
        };
        self.push(|work| {
            if hd {
                work.hd = Some(request);
            } else {
                work.interactive = Some(request);
            }
        });
        self.inflight.insert(key, now);
    }

    /// Native-resolution image for a held drag (memory only, never preloaded,
    /// only the newest one kept).
    pub fn hd_texture_for(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        time: f64,
    ) -> Option<egui::TextureHandle> {
        let key = hd_cache_key(path, time);
        if let Some(cached) = self.textures.get(&key) {
            let texture = cached.texture.clone();
            self.touch(&key);
            return Some(texture);
        }
        self.drop_other_hd(&key);
        self.request_thumbnail(ctx, key, path, time, true, true, 0);
        None
    }

    /// Forget previous native-resolution textures (only one is useful).
    fn drop_other_hd(&mut self, keep: &str) {
        let stale: Vec<String> = self
            .textures
            .keys()
            .filter(|key| key.contains(HD_KEY_MARKER) && key.as_str() != keep)
            .cloned()
            .collect();
        for key in stale {
            self.textures.remove(&key);
            self.order.retain(|entry| entry != &key);
        }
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
                // Native-resolution images are retried later; small ones are
                // not requested again.
                if !result.key.contains(HD_KEY_MARKER) {
                    self.failed.insert(result.key);
                }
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
            let cached = CachedTexture {
                time: result.time,
                bucket: result.bucket,
                texture,
            };
            if self.textures.insert(result.key.clone(), cached).is_none() {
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
        self.push(|work| work.stop = true);
        for worker in self.workers.drain(..) {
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

/// Background decoder: its own paused libmpv instance pulling claimed work
/// from the shared queue. Frames are read with `screenshot-raw` (raw pixels:
/// no image file, no encode/decode round trip).
fn worker(
    ctx: egui::Context,
    shared: Arc<(Mutex<WorkQueue>, Condvar)>,
    cache: Arc<Mutex<DiskCache>>,
    results: Sender<Generated>,
    stop: Arc<AtomicBool>,
) {
    let handle = mpv::create();
    if handle.is_null() {
        return;
    }
    let scale = format!("scale={THUMB_WIDTH}:-2");
    let options = [
        ("config", "no"),
        ("vo", "null"),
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
    let mut loaded: Option<String> = None;
    let mut scaled = true;
    // Time and signature of the last frame this worker produced, to know when
    // the video output has really rendered the new frame after a seek.
    let mut last_frame: Option<(f64, u64)> = None;

    'work: loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        // Wait for a claimable request; duplicates are filtered by the queue.
        let request = {
            let (lock, condvar) = &*shared;
            let mut work = match lock.lock() {
                Ok(work) => work,
                Err(_) => break,
            };
            loop {
                if work.stop || stop.load(Ordering::Relaxed) {
                    break 'work;
                }
                if let Some(request) = work.claim() {
                    break Some(request);
                }
                work = match condvar.wait(work) {
                    Ok(work) => work,
                    Err(_) => break 'work,
                };
            }
        };
        let Some(request) = request else {
            break;
        };
        // Native-resolution requests clear the scale filter; normal ones
        // restore it. Set before the seek so the frame is produced at the
        // right size. Only on transitions (the chain is reinitialized).
        if request.hd == scaled {
            let switched = if request.hd {
                // mpv requires the value argument even for `clr`.
                mpv::command(handle, &["vf", "clr", ""])
            } else {
                mpv::command(handle, &["vf", "set", scale.as_str()])
            };
            if switched >= 0 {
                scaled = !request.hd;
            }
        }
        // Disk cache first: no decode when the frame is already stored.
        // Native-resolution images are memory-only.
        let cached = if request.hd {
            None
        } else {
            cache.lock().ok().and_then(|mut cache| cache.load(&request.key))
        };
        if let Some(thumbnail) = cached {
            let time = thumbnail.time.unwrap_or(request.time);
            let _ = results.send(Generated {
                key: request.key.clone(),
                time,
                bucket: request.bucket,
                thumbnail: Some(thumbnail),
            });
            complete(&shared, &request.key, true);
            ctx.request_repaint();
            continue;
        }
        if loaded.as_deref() != Some(request.path.as_str()) {
            let mut flag = 0;
            let _ = mpv::get_property_flag(handle, "idle-active", &mut flag);
            if mpv::command(handle, &["loadfile", request.path.as_str(), "replace"]) < 0 {
                complete(&shared, &request.key, false);
                continue;
            }
            if !wait_for_event(handle, mpv::MPV_EVENT_FILE_LOADED, Duration::from_secs(5)) {
                complete(&shared, &request.key, false);
                continue;
            }
            loaded = Some(request.path.clone());
            last_frame = None;
        }
        let time = format!("{:.3}", request.time);
        // Keyframe for the fast background preload, exact for the interactive
        // hover image (the user compares it with the frame after clicking).
        let mode = if request.exact {
            "absolute"
        } else {
            "absolute+keyframes"
        };
        if mpv::command(handle, &["seek", time.as_str(), mode]) < 0 {
            complete(&shared, &request.key, false);
            continue;
        }
        let _ = wait_for_event(
            handle,
            mpv::MPV_EVENT_PLAYBACK_RESTART,
            Duration::from_secs(2),
        );
        // time-pos updates before the video output renders the new frame, so
        // an immediate screenshot can still be the PREVIOUS frame. Only accept
        // a frame that differs from the one before the seek (a cheap signature
        // comparison), with a bounded wait for genuinely identical frames.
        let reference = last_frame.or_else(|| {
            mpv::command_node(handle, &["screenshot-raw"])
                .and_then(|node| thumbnail_from_node(&node, handle, request.time))
                .map(|thumbnail| {
                    (
                        thumbnail.time.unwrap_or(f64::NAN),
                        frame_signature(&thumbnail.rgba),
                    )
                })
        });
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut generated = None;
        while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
            if let Some(node) = mpv::command_node(handle, &["screenshot-raw"]) {
                if let Some(thumbnail) = thumbnail_from_node(&node, handle, request.time) {
                    let time = thumbnail.time.unwrap_or(f64::NAN);
                    let signature = frame_signature(&thumbnail.rgba);
                    // Fresh when the position is the same (a keyframe seek may
                    // land on the frame already shown) or the pixels changed.
                    let fresh = reference.is_none_or(|(ref_time, ref_signature)| {
                        (time - ref_time).abs() <= 1e-3 || signature != ref_signature
                    });
                    generated = Some(thumbnail);
                    if fresh {
                        break;
                    }
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        if let Some(thumbnail) = &generated {
            last_frame = Some((
                thumbnail.time.unwrap_or(f64::NAN),
                frame_signature(&thumbnail.rgba),
            ));
        }
        if let Some(thumbnail) = &generated {
            if !request.hd {
                if let Ok(mut cache) = cache.lock() {
                    cache.store(&request.key, thumbnail);
                }
            }
        }
        // Native-resolution images are not marked done: they may be evicted
        // and requested again.
        complete(&shared, &request.key, generated.is_some() && !request.hd);
        let background = request.background;
        let time = generated
            .as_ref()
            .and_then(|thumbnail| thumbnail.time)
            .unwrap_or(request.time);
        let _ = results.send(Generated {
            key: request.key,
            time,
            bucket: request.bucket,
            thumbnail: generated,
        });
        ctx.request_repaint();
        if background {
            // Duty cycle: preloading must not starve playback or the UI on a
            // low-core CPU. Interactive requests simply wait this short nap.
            thread::sleep(Duration::from_millis(120));
        }
    }
    mpv::destroy(handle);
}

/// Build a thumbnail from a `screenshot-raw` node (w, h, stride, format, data).
fn thumbnail_from_node(
    node: &mpv::NodeValue,
    handle: *mut std::ffi::c_void,
    requested: f64,
) -> Option<Thumbnail> {
    let width = node.get("w")?.as_int()?.max(0) as u32;
    let height = node.get("h")?.as_int()?.max(0) as u32;
    let stride = node.get("stride")?.as_int()?.max(0) as usize;
    let format = node.get("format")?.as_str()?;
    let data = node.get("data")?.as_bytes()?;
    let rgba = raw_to_rgba(format, data, width, height, stride)?;
    // The frame really shown (a keyframe seek lands before the request).
    let mut actual = requested;
    let _ = mpv::get_property_double(handle, "time-pos", &mut actual);
    Some(Thumbnail {
        width,
        height,
        rgba,
        time: Some(if actual.is_finite() { actual } else { requested }),
    })
}

/// Mark a claimed request finished (and decoded, if it produced an image).
fn complete(shared: &Arc<(Mutex<WorkQueue>, Condvar)>, key: &str, decoded: bool) {
    let (lock, _) = &**shared;
    if let Ok(mut work) = lock.lock() {
        work.complete(key, decoded);
    }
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
            time: Some(12.5),
        };
        assert_eq!(Thumbnail::decode(&thumbnail.encode()), Some(thumbnail));
        assert_eq!(Thumbnail::decode(b"nope"), None);
        // A truncated payload is rejected.
        let mut bytes = Thumbnail {
            width: 2,
            height: 2,
            rgba: vec![0; 16],
            time: None,
        }
        .encode();
        bytes.pop();
        assert_eq!(Thumbnail::decode(&bytes), None);
        // Legacy VCT1 entries (no stored time) still decode.
        let mut legacy = Vec::new();
        legacy.extend_from_slice(b"VCT1");
        legacy.extend_from_slice(&1u32.to_le_bytes());
        legacy.extend_from_slice(&1u32.to_le_bytes());
        legacy.extend_from_slice(&[1, 2, 3, 4]);
        let decoded = Thumbnail::decode(&legacy).unwrap();
        assert_eq!(decoded.time, None);
        assert_eq!(decoded.rgba, vec![1, 2, 3, 4]);
    }

    #[test]
    fn bucket_mapping_spreads_over_the_video() {
        assert_eq!(bucket_for(0.0, 100.0), 0);
        assert_eq!(bucket_for(50.0, 100.0), BUCKETS_PER_VIDEO / 2);
        assert_eq!(bucket_for(100.0, 100.0), BUCKETS_PER_VIDEO - 1);
        assert_eq!(bucket_for(-5.0, 100.0), 0);
        assert_eq!(bucket_for(10.0, 0.0), 0);
        assert_eq!(bucket_for(f64::NAN, 100.0), 0);
        let middle = BUCKETS_PER_VIDEO / 2;
        let time = bucket_time(middle, 100.0);
        assert_eq!(bucket_for(time, 100.0), middle);
    }

    #[test]
    fn cache_key_depends_on_file_and_bucket() {
        let file = std::env::temp_dir().join("thumbnail-key.mkv");
        assert_ne!(cache_key(&file, 1), cache_key(&file, 2));
        assert_eq!(cache_key(&file, 1), cache_key(&file, 1));
        // The bucket layout is part of the key: changing the bucket count
        // never reuses images from another layout.
        assert!(cache_key(&file, 1).contains(&BUCKETS_PER_VIDEO.to_string()));
    }

    #[test]
    fn sparse_order_spreads_then_densifies() {
        assert_eq!(sparse_order(0), Vec::<usize>::new());
        assert_eq!(sparse_order(1), vec![0]);
        assert_eq!(sparse_order(8), vec![0, 4, 2, 6, 1, 3, 5, 7]);
        let order = sparse_order(200);
        // Every bucket exactly once...
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..200).collect::<Vec<_>>());
        // ...and the first entries already span the whole video.
        assert_eq!(&order[..4], &[0, 100, 50, 150]);
        assert!(order[..8].iter().max().unwrap() - order[..8].iter().min().unwrap() >= 175);
    }

    #[test]
    fn preload_order_serves_the_playback_position_first() {
        let order = preload_order(100, Some(50), 10);
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..100).collect::<Vec<_>>(), "every bucket once");
        assert_eq!(&order[..10], &(45..=54).collect::<Vec<_>>()[..]);
        // Without a focus it is the plain sparse order.
        assert_eq!(preload_order(100, None, 10), sparse_order(100));
        // Edges neither panic nor duplicate.
        assert_eq!(preload_order(10, Some(0), 6).len(), 10);
        assert_eq!(preload_order(10, Some(9), 6).len(), 10);
    }

    #[test]
    fn precise_key_is_quarter_second_granular() {
        let file = std::env::temp_dir().join("thumbnail-precise.mkv");
        assert_eq!(precise_cache_key(&file, 10.0), precise_cache_key(&file, 10.2));
        assert_ne!(precise_cache_key(&file, 10.0), precise_cache_key(&file, 10.3));
        assert_ne!(
            precise_cache_key(&file, 10.0),
            precise_cache_key(Path::new("/other.mkv"), 10.0)
        );
    }

    #[test]
    fn disk_cache_roundtrip_and_lru_eviction() {
        let dir = temp_dir("cache");
        let thumbnail = Thumbnail {
            width: 1,
            height: 1,
            rgba: vec![9, 8, 7, 6],
            time: Some(3.0),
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


    type SharedWork = Arc<(Mutex<WorkQueue>, Condvar)>;

    fn spawn_probe_workers(
        dir: &Path,
        count: usize,
    ) -> (
        SharedWork,
        Receiver<Generated>,
        Vec<JoinHandle<()>>,
        Arc<AtomicBool>,
    ) {
        let shared: SharedWork = Arc::new((Mutex::new(WorkQueue::default()), Condvar::new()));
        let (result_tx, result_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let cache = Arc::new(Mutex::new(DiskCache::new(
            dir.to_path_buf(),
            50 * 1024 * 1024,
        )));
        let mut handles = Vec::new();
        for index in 0..count {
            let worker_shared = shared.clone();
            let worker_stop = stop.clone();
            let worker_cache = cache.clone();
            let worker_results = result_tx.clone();
            let _ = index;
            handles.push(thread::spawn(move || {
                worker(
                    egui::Context::default(),
                    worker_shared,
                    worker_cache,
                    worker_results,
                    worker_stop,
                )
            }));
        }
        (shared, result_rx, handles, stop)
    }

    fn push_probe_requests(shared: &SharedWork, requests: Vec<Request>) {
        let (lock, condvar) = &**shared;
        let mut work = lock.lock().unwrap();
        work.preload.extend(requests);
        condvar.notify_all();
    }

    fn stop_probe_workers(
        shared: &SharedWork,
        stop: &Arc<AtomicBool>,
        handles: Vec<JoinHandle<()>>,
    ) {
        stop.store(true, Ordering::Relaxed);
        {
            let (lock, condvar) = &**shared;
            lock.lock().unwrap().stop = true;
            condvar.notify_all();
        }
        for handle in handles {
            let _ = handle.join();
        }
    }

    #[test]
    #[ignore = "manual probe: needs PV_THUMB_PROBE=<media file>"]
    fn probe_worker_generates_a_thumbnail() {
        let path = std::env::var("PV_THUMB_PROBE").expect("set PV_THUMB_PROBE");
        let dir = temp_dir("worker");
        let (shared, result_rx, handles, stop) = spawn_probe_workers(&dir, 1);
        push_probe_requests(
            &shared,
            vec![Request {
                key: "probe".to_string(),
                path: path.clone(),
                time: 2.0,
                exact: true,
                hd: false,
                background: false,
                bucket: 0,
            }],
        );
        let generated = result_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let thumbnail = generated.thumbnail.expect("a thumbnail is decoded");
        assert!(thumbnail.width <= THUMB_WIDTH);
        assert_eq!(
            thumbnail.rgba.len(),
            thumbnail.width as usize * thumbnail.height as usize * 4
        );
        // The preload backlog is decoded too, in the given order.
        push_probe_requests(
            &shared,
            vec![
                Request {
                    key: "probe-pre-1".to_string(),
                    path: path.clone(),
                    time: 0.5,
                    exact: false,
                hd: false,
                    background: false,
                    bucket: 1,
                },
                Request {
                    key: "probe-pre-2".to_string(),
                    path,
                    time: 1.5,
                    exact: false,
                hd: false,
                    background: false,
                    bucket: 2,
                },
            ],
        );
        let mut preloaded = Vec::new();
        while preloaded.len() < 2 {
            let generated = result_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(
                generated.thumbnail.is_some(),
                "preload decodes {}",
                generated.key
            );
            preloaded.push(generated.key);
        }
        assert_eq!(preloaded, vec!["probe-pre-1", "probe-pre-2"]);
        // Native-resolution request (held drag), then back to the scaled path.
        for (key, hd) in [("probe-hd", true), ("probe-normal-2", false)] {
            push_probe_requests(
                &shared,
                vec![Request {
                    key: key.to_string(),
                    path: std::env::var("PV_THUMB_PROBE").unwrap(),
                    time: 1.0,
                    exact: true,
                    hd,
                    background: false,
                    bucket: 0,
                }],
            );
            let generated = result_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            let thumbnail = generated.thumbnail.expect("decoded thumbnail");
            if hd {
                assert_eq!(thumbnail.width, 64, "native resolution for {key}");
            } else {
                assert_eq!(thumbnail.width, THUMB_WIDTH, "scaled for {key}");
            }
        }
        stop_probe_workers(&shared, &stop, handles);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn frame_signature_detects_a_new_frame() {
        let first = vec![0u8; 160 * 90 * 4];
        assert_eq!(frame_signature(&first), frame_signature(&first.clone()));
        let mut changed = first.clone();
        changed[100] = 1;
        assert_ne!(frame_signature(&first), frame_signature(&changed));
        // Length is part of it (scaled vs native frames).
        assert_ne!(frame_signature(&first), frame_signature(&first[..100]));
        // Large frames only sample, but a change in a sampled region counts.
        let mut large = vec![7u8; 2_000_000];
        let before = frame_signature(&large);
        large[1_000_000] = 8;
        assert_ne!(before, frame_signature(&large));
    }

    #[test]
    fn raw_pixels_convert_to_rgba_with_stride() {
        // 2x2 bgr0 with one padded pixel per row (stride 12 instead of 8).
        let data = [
            0, 0, 255, 0, 0, 255, 0, 0, 9, 9, 9, 9, // row 0: red, green
            255, 0, 0, 0, 0, 0, 255, 0, 9, 9, 9, 9, // row 1: blue, red
        ];
        let rgba = raw_to_rgba("bgr0", &data, 2, 2, 12).unwrap();
        assert_eq!(
            rgba,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, // red, green
                0, 0, 255, 255, 255, 0, 0, 255, // blue, red
            ]
        );
        // Alpha is kept for bgra.
        let rgba = raw_to_rgba("bgra", &[1, 2, 3, 4], 1, 1, 4).unwrap();
        assert_eq!(rgba, vec![3, 2, 1, 4]);
        // Unknown format or truncated data is rejected.
        assert_eq!(raw_to_rgba("nv12", &[0; 8], 1, 1, 4), None);
        assert_eq!(raw_to_rgba("bgr0", &[0; 3], 1, 1, 4), None);
        assert_eq!(raw_to_rgba("bgr0", &[], 0, 0, 0), None);
    }

    #[test]
    #[ignore = "manual probe: needs PV_THUMB_PROBE=<media file>"]
    fn probe_worker_throughput() {
        let path = std::env::var("PV_THUMB_PROBE").expect("set PV_THUMB_PROBE");
        let dir = temp_dir("throughput");
        let (shared, result_rx, handles, stop) = spawn_probe_workers(&dir, 2);
        let requests: Vec<Request> = (0..10)
            .map(|index| Request {
                key: format!("probe-{index}"),
                path: path.clone(),
                time: 0.3 + index as f64 * 0.3,
                exact: false,
                hd: false,
                background: false,
                bucket: index,
            })
            .collect();
        push_probe_requests(&shared, requests);
        let start = Instant::now();
        for _ in 0..10 {
            let generated = result_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(generated.thumbnail.is_some(), "decode {}", generated.key);
        }
        eprintln!("10 thumbnails in {:?}", start.elapsed());
        // Per-image latency once the workers are warm.
        for index in 10..15 {
            push_probe_requests(
                &shared,
                vec![Request {
                    key: format!("probe-{index}"),
                    path: std::env::var("PV_THUMB_PROBE").unwrap(),
                    time: 0.2 + index as f64 * 0.2,
                    exact: false,
                hd: false,
                    background: false,
                    bucket: index,
                }],
            );
            let started = Instant::now();
            let _ = result_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            eprintln!("single thumbnail in {:?}", started.elapsed());
        }
        stop_probe_workers(&shared, &stop, handles);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "manual probe: needs PV_THUMB_PROBE_HD=<1080p media file>"]
    fn probe_hd_latency() {
        let path = std::env::var("PV_THUMB_PROBE_HD").expect("set PV_THUMB_PROBE_HD");
        let dir = temp_dir("hdlatency");
        let (shared, result_rx, handles, stop) = spawn_probe_workers(&dir, 1);
        // Warm the worker/file load first.
        push_probe_requests(
            &shared,
            vec![Request {
                key: "warm".to_string(),
                path: path.clone(),
                time: 1.0,
                exact: false,
                hd: false,
                background: false,
                bucket: 0,
            }],
        );
        let _ = result_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        for (time, exact) in [(2.0, true), (8.0, true), (15.0, true), (2.0, false), (8.0, false), (15.0, false)] {
            push_probe_requests(
                &shared,
                vec![Request {
                    key: format!("hd-{time}-{exact}"),
                    path: path.clone(),
                    time,
                    exact,
                    hd: true,
                    background: false,
                    bucket: 0,
                }],
            );
            let started = Instant::now();
            let generated = result_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            eprintln!(
                "HD at {time} exact={exact}: {:?} -> {:?}",
                started.elapsed(),
                generated.thumbnail.map(|thumb| (thumb.width, thumb.height, thumb.time))
            );
        }
        stop_probe_workers(&shared, &stop, handles);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "manual probe: needs PV_THUMB_PROBE=<media file>"]
    fn probe_screenshot_raw() {
        let path = std::env::var("PV_THUMB_PROBE").expect("set PV_THUMB_PROBE");
        let dir = temp_dir("shot");
        let outdir = dir.to_string_lossy().into_owned();
        for vo in ["image", "null"] {
            let handle = mpv::create();
            let options = [
                ("config", "no"),
                ("vo", vo),
                ("vo-image-outdir", outdir.as_str()),
                ("audio", "no"),
                ("pause", "yes"),
                ("idle", "yes"),
                ("keep-open", "yes"),
                ("hr-seek", "yes"),
            ];
            for (name, value) in options {
                let _ = mpv::set_option_string(handle, name, value);
            }
            if mpv::initialize(handle) < 0 {
                eprintln!("{vo}: init failed");
                mpv::destroy(handle);
                continue;
            }
            let _ = mpv::request_event(handle, mpv::MPV_EVENT_FILE_LOADED, 1);
            let _ = mpv::request_event(handle, mpv::MPV_EVENT_PLAYBACK_RESTART, 1);
            let _ = mpv::command(handle, &["loadfile", path.as_str(), "replace"]);
            let _ = wait_for_event(handle, mpv::MPV_EVENT_FILE_LOADED, Duration::from_secs(5));
            let _ = mpv::command(handle, &["seek", "2.0", "absolute+keyframes"]);
            let _ = wait_for_event(
                handle,
                mpv::MPV_EVENT_PLAYBACK_RESTART,
                Duration::from_secs(3),
            );
            match mpv::command_node(handle, &["screenshot-raw"]) {
                Some(node) => eprintln!(
                    "{vo}: w={:?} h={:?} stride={:?} format={:?} bytes={:?}",
                    node.get("w").and_then(mpv::NodeValue::as_int),
                    node.get("h").and_then(mpv::NodeValue::as_int),
                    node.get("stride").and_then(mpv::NodeValue::as_int),
                    node.get("format").and_then(mpv::NodeValue::as_str),
                    node.get("data")
                        .and_then(mpv::NodeValue::as_bytes)
                        .map(|bytes| bytes.len()),
                ),
                None => eprintln!("{vo}: screenshot-raw failed"),
            }
            mpv::destroy(handle);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "manual probe: needs PV_THUMB_PROBE=<media file>"]
    fn probe_screenshot_freshness() {
        let path = std::env::var("PV_THUMB_PROBE").expect("set PV_THUMB_PROBE");
        let handle = mpv::create();
        for (name, value) in [("config", "no"), ("vo", "null"), ("audio", "no"), ("pause", "yes"), ("idle", "yes"), ("keep-open", "yes")] {
            let _ = mpv::set_option_string(handle, name, value);
        }
        assert!(mpv::initialize(handle) >= 0);
        let _ = mpv::request_event(handle, mpv::MPV_EVENT_FILE_LOADED, 1);
        let _ = mpv::request_event(handle, mpv::MPV_EVENT_PLAYBACK_RESTART, 1);
        let _ = mpv::command(handle, &["loadfile", path.as_str(), "replace"]);
        let _ = wait_for_event(handle, mpv::MPV_EVENT_FILE_LOADED, Duration::from_secs(5));
        let shot = |handle| -> Vec<u8> {
            let node = mpv::command_node(handle, &["screenshot-raw"]).expect("screenshot");
            node.get("data").and_then(mpv::NodeValue::as_bytes).unwrap().to_vec()
        };
        let block = |handle, time: f64| {
            let _ = mpv::command(handle, &["seek", &format!("{time:.3}"), "absolute+keyframes"]);
            let _ = wait_for_event(handle, mpv::MPV_EVENT_PLAYBACK_RESTART, Duration::from_secs(2));
        };
        block(handle, 0.0);
        let first = shot(handle);
        block(handle, 15.0);
        let immediate = shot(handle);
        thread::sleep(Duration::from_millis(250));
        let later = shot(handle);
        eprintln!(
            "immediate==first: {}  immediate==later: {}  later==first: {}",
            immediate == first,
            immediate == later,
            later == first
        );
        // How long the worker's freshness check would wait for the new frame.
        let started = Instant::now();
        let first_signature = frame_signature(&first);
        let mut waited = None;
        while started.elapsed() < Duration::from_millis(500) {
            if frame_signature(&shot(handle)) != first_signature {
                waited = Some(started.elapsed());
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        eprintln!("fresh frame after {:?}", waited);
        mpv::destroy(handle);
    }

    #[test]
    fn boosting_moves_the_hover_neighborhood_first() {
        let request = |key: &str| Request {
            key: key.to_string(),
            path: String::new(),
            time: 0.0,
            exact: false,
                hd: false,
            background: false,
            bucket: 0,
        };
        let mut queue = WorkQueue {
            preload: ["a", "b", "c", "d", "e"].into_iter().map(request).collect(),
            ..WorkQueue::default()
        };
        queue.boost(vec![request("c"), request("d")]);
        let keys: Vec<&str> = queue
            .preload
            .iter()
            .map(|queued| queued.key.as_str())
            .collect();
        assert_eq!(keys, ["c", "d", "a", "b", "e"]);
        // Unknown keys are ignored.
        queue.boost(vec![request("zz")]);
        assert_eq!(queue.preload.len(), 5);
    }


    #[test]
    fn a_frame_is_claimed_by_one_worker_only() {
        let request = |key: &str| Request {
            key: key.to_string(),
            path: String::new(),
            time: 0.0,
            exact: false,
                hd: false,
            background: false,
            bucket: 0,
        };
        let mut queue = WorkQueue {
            preload: vec![request("a"), request("a"), request("b")].into(),
            ..WorkQueue::default()
        };
        let first = queue.claim().unwrap();
        let second = queue.claim().unwrap();
        assert_eq!(first.key, "a");
        assert_eq!(second.key, "b", "the duplicate a is dropped");
        assert_eq!(queue.claim(), None);
        // A key already decoded is never decoded again.
        queue.complete("a", true);
        queue.preload.push_back(request("a"));
        assert_eq!(queue.claim(), None);
    }

    #[test]
    fn native_resolution_requests_outrank_hover_and_preload() {
        let request = |key: &str| Request {
            key: key.to_string(),
            path: String::new(),
            time: 0.0,
            exact: false,
            hd: false,
            background: false,
            bucket: 0,
        };
        let mut queue = WorkQueue {
            preload: [request("p")].into(),
            interactive: Some(request("i")),
            hd: Some(request("h")),
            ..WorkQueue::default()
        };
        assert_eq!(queue.claim().unwrap().key, "h");
        assert_eq!(queue.claim().unwrap().key, "i");
        assert_eq!(queue.claim().unwrap().key, "p");
        assert_eq!(queue.claim(), None);
    }
}
