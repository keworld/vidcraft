//! ffmpeg-based storyboard generator: JPEG frames piped to RAM.
//!
//! One gap-scheduler-driven ffmpeg child at a time fills the storyboard,
//! reacting to cursor demands. Everything is cancellable; every child is
//! always killed and waited for.

use std::io::BufReader;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use super::map::{frame_size_for, Layout};
use super::service::Generation;

/// One decoded frame (already cropped to the video aspect), stored as a
/// complete JPEG image: ~4-10x smaller than raw pixels in RAM. It is only
/// decoded to RGBA when a texture is uploaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub data: Vec<u8>,
}

/// Splits an ffmpeg MJPEG stream into complete JPEG images (SOI..EOI).
struct JpegReader<R: std::io::BufRead> {
    reader: R,
}

impl<R: std::io::BufRead> JpegReader<R> {
    fn new(reader: R) -> Self {
        Self { reader }
    }

    /// Next complete JPEG image, None at end of stream.
    fn next_image(&mut self) -> Option<Vec<u8>> {
        let mut image = Vec::new();
        let mut previous = 0u8;
        let mut started = false;
        loop {
            let buffer = match self.reader.fill_buf() {
                Ok(buffer) if !buffer.is_empty() => buffer,
                _ => return None,
            };
            let mut consumed = 0;
            let mut found = false;
            for &byte in buffer {
                consumed += 1;
                if started {
                    image.push(byte);
                    if previous == 0xff && byte == 0xd9 {
                        found = true;
                        break;
                    }
                } else if previous == 0xff && byte == 0xd8 {
                    image.extend_from_slice(&[0xff, 0xd8]);
                    started = true;
                }
                previous = byte;
            }
            self.reader.consume(consumed);
            if found {
                return Some(image);
            }
        }
    }
}

/// One generated frame, stamped with the generation it belongs to.
#[derive(Debug, Clone)]
pub struct GeneratedFrame {
    pub generation: Generation,
    pub slot: usize,
    /// Frame pixel size (the video aspect, no letterbox).
    pub width: usize,
    pub height: usize,
    pub frame: Frame,
}

/// New storyboard generator output (Phase 3a/3b).
#[derive(Debug, Clone)]
pub enum GeneratedItem {
    /// Dense slot frame (Phase B).
    DenseFrame(GeneratedFrame),
    /// Sparse keyframe frame with exact PTS (Phase A).
    Keyframe { generation: Generation, pts_ms: u64, width: usize, height: usize, frame: Frame },
    /// Keyframe scan completed.
    KeyframesComplete { generation: Generation, keyframes_ms: Vec<u64> },
    /// Dense batch completed (for progress accounting).
    DenseBatchDone { generation: Generation },
}

/// Everything the generator thread needs for one media.
#[derive(Debug, Clone)]
pub struct GenerateRequest {
    pub generation: Generation,
    pub path: String,
    pub layout: Layout,
}

/// Upper bound for the configurable decoder threads (Preferences).
pub const MAX_DECODE_THREADS: usize = 8;

/// Optional knobs for one generation run.
#[derive(Debug, Clone, Default)]
pub struct SpawnOptions {
    /// Slots already decoded (restored from the cache).
    pub resume: Vec<bool>,
    /// Decoder threads for the ffmpeg child (default 1, the measured
    /// single-thread baseline); clamped to [1, MAX_DECODE_THREADS].
    pub threads: Option<usize>,
}

/// Latest position the user is reviewing on the seek bar. Demand-first
/// scheduling: it is served before any background work.
#[derive(Debug, Clone, Copy, PartialEq)]
struct CursorDemand {
    time_s: f64,
    commit: bool,
}

#[derive(Debug, Default)]
struct Demand {
    state: Mutex<DemandState>,
    wake: Condvar,
}

#[derive(Debug, Default)]
struct DemandState {
    cursor: Option<CursorDemand>,
    /// Set under the same lock as the condvar: no lost wake-up on shutdown.
    cancelled: bool,
}

impl Demand {
    fn set(&self, time: f64) {
        if let Ok(mut state) = self.state.lock() {
            state.cursor = Some(CursorDemand { time_s: time, commit: false });
            self.wake.notify_all();
        }
    }

    fn set_commit(&self, time: f64) {
        if let Ok(mut state) = self.state.lock() {
            state.cursor = Some(CursorDemand { time_s: time, commit: true });
            self.wake.notify_all();
        }
    }

    /// Wake the worker and make it exit. Must be called before joining the
    /// generator thread, or the waiter would never wake up.
    fn cancel(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.cancelled = true;
            self.wake.notify_all();
        }
    }

    fn is_cancelled(&self) -> bool {
        self.state.lock().map(|s| s.cancelled).unwrap_or(true)
    }

    /// Wait for a cursor demand or cancellation. Returns (cursor, cancelled).
    fn wait_next(&self, timeout: std::time::Duration) -> (Option<CursorDemand>, bool) {
        let mut state = match self.state.lock() {
            Ok(s) => s,
            Err(_) => return (None, true),
        };
        if !state.cancelled && state.cursor.is_none() {
            let (guard, _) = self.wake.wait_timeout(state, timeout).unwrap_or_else(|e| e.into_inner());
            state = guard;
        }
        let cursor = state.cursor.take();
        let cancelled = state.cancelled;
        (cursor, cancelled)
    }
}

/// Running generator: cancels and joins on drop.
#[derive(Debug)]
pub struct Generator {
    cancel: Arc<AtomicBool>,
    demand: Arc<Demand>,
    handle: Option<JoinHandle<()>>,
}

/// One-shot ffmpeg child runner for Phase A/B (no cursor scheduler).
#[derive(Debug)]
pub struct GeneratorV2 {
    cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl GeneratorV2 {
    pub fn is_finished(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| h.is_finished())
    }

    pub fn cancel(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for GeneratorV2 {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(Debug, Clone)]
pub struct KeyframeScanRequest {
    pub generation: Generation,
    pub path: String,
    pub layout: Layout,
    pub threads: usize,
    pub start_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct DenseBatchRequest {
    pub generation: Generation,
    pub path: String,
    pub layout: Layout,
    pub ranges: Vec<super::policy::Range>,
    pub keyframes_ms: Vec<u64>,
    pub threads: usize,
}

fn stop_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

pub fn spawn_keyframe_scan(
    request: KeyframeScanRequest,
    results: Sender<GeneratedItem>,
) -> GeneratorV2 {
    let cancel = Arc::new(AtomicBool::new(false));
    let thread_cancel = cancel.clone();
    let handle = thread::spawn(move || {
        run_keyframe_scan(request, results, thread_cancel);
    });
    GeneratorV2 { cancel, handle: Some(handle) }
}

pub fn spawn_dense_batch(
    request: DenseBatchRequest,
    results: Sender<GeneratedItem>,
) -> GeneratorV2 {
    let cancel = Arc::new(AtomicBool::new(false));
    let thread_cancel = cancel.clone();
    let handle = thread::spawn(move || {
        run_dense_batch(request, results, thread_cancel);
    });
    GeneratorV2 { cancel, handle: Some(handle) }
}

/// Pair JPEG images from stdout with showinfo PTS lines from stderr.
///
/// Always keeps draining stdout: ffmpeg blocks when the stdout pipe fills, and
/// when it blocks its stderr log lines stop flushing too, so waiting for a PTS
/// before reading the next image deadlocks. Images are queued and paired with
/// PTS in order as the lines arrive.
fn pump_pairs(
    stdout: impl std::io::Read,
    stderr: Option<std::process::ChildStderr>,
    tx: Sender<(f64, Vec<u8>)>,
) {
    let (pts_tx, pts_rx) = std::sync::mpsc::channel::<f64>();
    let pts_thread = stderr.map(|stderr| {
        thread::spawn(move || {
            use std::io::BufRead;
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if let Some(pts) = parse_showinfo_pts(&line) {
                    if pts_tx.send(pts).is_err() {
                        break;
                    }
                }
            }
        })
    });

    let mut images = JpegReader::new(BufReader::new(stdout));
    let mut image_queue: std::collections::VecDeque<Vec<u8>> = std::collections::VecDeque::new();
    let mut pts_queue: std::collections::VecDeque<f64> = std::collections::VecDeque::new();
    // Pair only when both sides are available, so a PTS that arrives before its
    // image is never dropped (that would shift every later pair).
    let pair_all = |image_queue: &mut std::collections::VecDeque<Vec<u8>>,
                        pts_queue: &mut std::collections::VecDeque<f64>|
     -> bool {
        while !pts_queue.is_empty() && !image_queue.is_empty() {
            let pts = pts_queue.pop_front().unwrap();
            let data = image_queue.pop_front().unwrap();
            if tx.send((pts, data)).is_err() {
                return false;
            }
        }
        true
    };
    loop {
        while let Ok(pts) = pts_rx.try_recv() {
            pts_queue.push_back(pts);
        }
        if !pair_all(&mut image_queue, &mut pts_queue) {
            return;
        }
        match images.next_image() {
            Some(data) => image_queue.push_back(data),
            None => break,
        }
    }
    // stdout ended: drain the remaining PTS lines and pair them in order.
    while let Ok(pts) = pts_rx.recv() {
        pts_queue.push_back(pts);
    }
    let _ = pair_all(&mut image_queue, &mut pts_queue);
    if let Some(t) = pts_thread {
        let _ = t.join();
    }
}

fn run_keyframe_scan(request: KeyframeScanRequest, results: Sender<GeneratedItem>, cancel: Arc<AtomicBool>) {
    let Some((display_width, display_height)) = probe_display_size(&request.path) else { return; };
    let (width, height) = frame_size_for(display_width, display_height);
    let args = super::command::args(super::command::StoryboardCommand::KeyframeScan {
        path: &request.path,
        start_ms: request.start_ms,
        width,
        height,
        threads: request.threads.clamp(1, MAX_DECODE_THREADS),
    });
    let mut child = match spawn_ffmpeg(&args) {
        Some(c) => c,
        None => return,
    };
    let Some(stdout) = child.stdout.take() else { stop_child(&mut child); return; };
    let stderr = child.stderr.take();
    let (tx, rx) = std::sync::mpsc::channel::<(f64, Vec<u8>)>();
    let reader = thread::spawn(move || pump_pairs(stdout, stderr, tx));

    let mut keyframes_ms: Vec<u64> = Vec::new();
    let resume_floor_ms = request.start_ms.unwrap_or(0);
    let mut saw_any = false;
    while !cancel.load(Ordering::Relaxed) {
        match rx.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok((pts, data)) => {
                if !pts.is_finite() || pts < 0.0 { continue; }
                let pts_ms = (pts * 1000.0).round() as u64;
                if resume_floor_ms > 0 && pts_ms < resume_floor_ms { continue; }
                saw_any = true;
                keyframes_ms.push(pts_ms);
                let _ = results.send(GeneratedItem::Keyframe {
                    generation: request.generation,
                    pts_ms,
                    width,
                    height,
                    frame: Frame { data },
                });
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if reader.is_finished() { break; }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if cancel.load(Ordering::Relaxed) {
        stop_child(&mut child);
    } else {
        let _ = child.wait();
    }
    let _ = reader.join();
    if cancel.load(Ordering::Relaxed) { return; }
    keyframes_ms.sort_unstable();
    keyframes_ms.dedup();
    // If resumed scan produced nothing (e.g. watermark near EOF), keep prior keyframes by
    // reporting completion only when we actually scanned from start or saw frames.
    if resume_floor_ms == 0 || saw_any || keyframes_ms.is_empty() {
        let _ = results.send(GeneratedItem::KeyframesComplete {
            generation: request.generation,
            keyframes_ms,
        });
    }
}

fn run_dense_batch(request: DenseBatchRequest, results: Sender<GeneratedItem>, cancel: Arc<AtomicBool>) {
    if request.ranges.is_empty() { return; }
    let Some((display_width, display_height)) = probe_display_size(&request.path) else { return; };
    let (width, height) = frame_size_for(display_width, display_height);
    let args = super::command::args(super::command::StoryboardCommand::DenseRanges {
        path: &request.path,
        ranges: &request.ranges,
        keyframes_ms: &request.keyframes_ms,
        width,
        height,
        fps: request.layout.fps,
        threads: request.threads.clamp(1, MAX_DECODE_THREADS),
    });
    let mut child = match spawn_ffmpeg(&args) {
        Some(c) => c,
        None => return,
    };
    let Some(stdout) = child.stdout.take() else { stop_child(&mut child); return; };
    let stderr = child.stderr.take();
    let (tx, rx) = std::sync::mpsc::channel::<(f64, Vec<u8>)>();
    let reader = thread::spawn(move || pump_pairs(stdout, stderr, tx));

    // Map decoded frames to slots by PTS. Ranges are consumed in order; frames
    // before a range start are keyframe/seek lead-in and are dropped (C2), and
    // frames past the last range end the batch.
    let mut range_idx: usize = 0;
    let mut last_slot: Option<usize> = None;
    let fps = request.layout.fps.max(1) as f64;
    let half_slot = 0.5 / fps;

    while !cancel.load(Ordering::Relaxed) {
        match rx.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok((pts, data)) => {
                if !pts.is_finite() || pts < 0.0 { continue; }
                let slot_by_pts = (pts * fps).round() as i64;
                if slot_by_pts < 0 { continue; }
                let slot_by_pts = slot_by_pts as usize;
                // Skip whole ranges this frame is past.
                while range_idx < request.ranges.len()
                    && slot_by_pts >= request.ranges[range_idx].end_slot
                {
                    range_idx += 1;
                }
                let Some(range) = request.ranges.get(range_idx).copied() else {
                    // Past the last requested range: normal end of this batch.
                    break;
                };
                if slot_by_pts < range.start_slot {
                    // Lead-in before the requested range (preroll/seek): drop.
                    continue;
                }
                // Accept a boundary frame rounded one slot early when its PTS is
                // within half a slot of the range start (source fps rounding).
                let chosen_slot = if slot_by_pts < range.end_slot {
                    slot_by_pts
                } else if slot_by_pts == range.start_slot.saturating_sub(1)
                    && (pts - range.start_slot as f64 / fps).abs() <= half_slot + 0.001
                {
                    range.start_slot
                } else {
                    continue;
                };
                if let Some(last) = last_slot {
                    if chosen_slot <= last {
                        if std::env::var_os("PV_STORYBOARD_DEBUG").is_some() {
                            eprintln!("DROP slot {chosen_slot} <= last {last} (pts {pts})");
                        }
                        continue;
                    }
                }
                last_slot = Some(chosen_slot);
                let _ = results.send(GeneratedItem::DenseFrame(GeneratedFrame {
                    generation: request.generation,
                    slot: chosen_slot,
                    width,
                    height,
                    frame: Frame { data },
                }));
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if reader.is_finished() { break; }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    if cancel.load(Ordering::Relaxed) {
        stop_child(&mut child);
    } else {
        let _ = child.wait();
    }
    let _ = reader.join();
    if !cancel.load(Ordering::Relaxed) {
        let _ = results.send(GeneratedItem::DenseBatchDone { generation: request.generation });
    }
}

impl Generator {
    /// Spawn the generation thread; frames are sent through `results`.
    pub fn spawn(request: GenerateRequest, results: Sender<GeneratedFrame>) -> Self {
        Self::spawn_with(request, results, SpawnOptions::default())
    }

    /// Spawn with options: cached slots are skipped (resume) and the ffmpeg
    /// child gets the configured decoder thread count.
    pub fn spawn_with(
        request: GenerateRequest,
        results: Sender<GeneratedFrame>,
        options: SpawnOptions,
    ) -> Self {
        let threads = options.threads.unwrap_or(1).clamp(1, MAX_DECODE_THREADS);
        let resume = options.resume;
        let cancel = Arc::new(AtomicBool::new(false));
        let demand = Arc::new(Demand::default());
        let thread_cancel = cancel.clone();
        let thread_demand = demand.clone();
        let handle = thread::spawn(move || {
            run(request, results, thread_cancel, thread_demand, resume, threads)
        });
        Self {
            cancel,
            demand,
            handle: Some(handle),
        }
    }

    /// Ask for the frames around a position the user is reviewing: served
    /// before any background work (latest demand wins).
    pub fn demand(&self, time_s: f64) {
        self.demand.set(time_s);
    }

    /// Commit demand (click/release): bypasses dwell debounce in scheduler.
    pub fn demand_commit(&self, time_s: f64) {
        self.demand.set_commit(time_s);
    }

    /// Whether the generation thread has finished (every slot decided).
    pub fn is_finished(&self) -> bool {
        self.handle
            .as_ref()
            .is_some_and(|handle| handle.is_finished())
    }

    /// Ask the thread to stop and wait for the child to be reaped.
    pub fn cancel(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        // Wake the scheduler thread: it may be parked on the condvar.
        self.demand.cancel();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Generator {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Filter chain: square pixels, then exactly the frame size computed from the
/// video aspect. No padding - black bars are the display frame's job.
pub fn scale_filter(width: usize, height: usize) -> String {
    format!("scale=iw*sar:ih,setsar=1,scale={width}:{height}")
}

/// Source frame rate of the first video stream, from ffprobe.
pub fn probe_source_fps(path: &str) -> Option<f64> {
    let args = super::command::args(super::command::StoryboardCommand::ProbeSourceFps { path });
    let output = Command::new("ffprobe")
        .args(&args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    parse_frame_rate(&String::from_utf8_lossy(&output.stdout))
}

/// Parse an ffprobe frame rate (`24/1`, `30000/1001`, `24`).
pub fn parse_frame_rate(text: &str) -> Option<f64> {
    let line = text.lines().next()?.trim();
    let (num, den) = match line.split_once('/') {
        Some((num, den)) => (num.trim(), den.trim()),
        None => (line, "1"),
    };
    let num: f64 = num.parse().ok()?;
    let den: f64 = den.parse().ok()?;
    if num <= 0.0 || den <= 0.0 {
        return None;
    }
    Some(num / den)
}

/// Displayed size (SAR applied) of the first video stream, from ffprobe.
pub fn probe_display_size(path: &str) -> Option<(f64, f64)> {
    let args = super::command::args(super::command::StoryboardCommand::ProbeDisplaySize { path });
    let output = Command::new("ffprobe")
        .args(&args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    parse_probe_csv(&String::from_utf8_lossy(&output.stdout))
}

/// Parse ffprobe `width,height,sar` into the displayed (width, height).
pub fn parse_probe_csv(text: &str) -> Option<(f64, f64)> {
    let line = text.lines().next()?.trim();
    let mut parts = line.split(',');
    let width: f64 = parts.next()?.trim().parse().ok()?;
    let height: f64 = parts.next()?.trim().parse().ok()?;
    let sar = parts.next().unwrap_or("1:1").trim();
    let sar = match sar.split_once(':') {
        Some((num, den)) => match (num.trim().parse::<f64>(), den.trim().parse::<f64>()) {
            (Ok(num), Ok(den)) if num > 0.0 && den > 0.0 => num / den,
            _ => 1.0,
        },
        None => 1.0,
    };
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some((width * sar, height))
}

/// Spawn the single scheduler child. stderr is piped for the showinfo PTS
/// stream and always drained by a reader thread (no unread-pipe deadlock).
fn spawn_ffmpeg(args: &[String]) -> Option<Child> {
    Command::new("ffmpeg")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()
}

/// Kill and reap a child, ignoring errors (it may have exited already).
fn stop(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Shared inputs of one generation run (keeps helpers small).
struct DecodeContext {
    path: String,
    layout: Layout,
    generation: Generation,
    width: usize,
    height: usize,
    resume: Vec<bool>,
    threads: usize,
}

fn run(
    request: GenerateRequest,
    results: Sender<GeneratedFrame>,
    cancel: Arc<AtomicBool>,
    demand: Arc<Demand>,
    resume: Vec<bool>,
    threads: usize,
) {
    let Some((display_width, display_height)) = probe_display_size(&request.path) else {
        // Unusable media/ffprobe: stop quietly, no fallback decode.
        return;
    };
    // Thumbnails are a fifth of the video's own displayed size.
    let (width, height) = frame_size_for(display_width, display_height);
    let context = DecodeContext {
        path: request.path,
        layout: request.layout,
        generation: request.generation,
        width,
        height,
        resume,
        threads,
    };
    run_scheduler(context, results, cancel, demand);
}

/// One running ffmpeg child and its decoded frame stream. The scheduler owns
/// at most one of these at any time (I1).
#[cfg(test)]
static LIVE_CHILDREN: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static MAX_LIVE_CHILDREN: AtomicUsize = AtomicUsize::new(0);

/// Test-only I1 instrumentation: one ffmpeg child at a time.
#[cfg(test)]
pub fn reset_child_counters() {
    LIVE_CHILDREN.store(0, Ordering::Relaxed);
    MAX_LIVE_CHILDREN.store(0, Ordering::Relaxed);
}

/// Test-only I1 result (peak simultaneously live children).
#[cfg(test)]
pub fn max_live_children() -> usize {
    MAX_LIVE_CHILDREN.load(Ordering::Relaxed)
}

/// Test-only scheduler trace (Phase 3a measurements). The production build
/// has none of this instrumentation.
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub struct SchedEvent {
    pub kind: &'static str,
    pub slot: usize,
    pub value_ms: Option<u64>,
}

#[cfg(test)]
static SCHED_EVENTS: Mutex<Vec<SchedEvent>> = Mutex::new(Vec::new());

#[cfg(test)]
pub fn take_sched_events() -> Vec<SchedEvent> {
    SCHED_EVENTS
        .lock()
        .map(|mut events| events.drain(..).collect())
        .unwrap_or_default()
}

#[cfg(test)]
fn sched_event(kind: &'static str, slot: usize, value_ms: Option<u64>) {
    if let Ok(mut events) = SCHED_EVENTS.lock() {
        events.push(SchedEvent {
            kind,
            slot,
            value_ms,
        });
    }
}

/// Runtime defaults frozen by the Phase 3a gate. Tests may still override
/// them through `PV_THUMB_*` env vars for sweeps; production uses these values.
const DEFAULT_T_DWELL_MS: scheduler::Ms = 80;
const DEFAULT_MAX_DEFER_MS: scheduler::Ms = 300;
const DEFAULT_BREAKEVEN_S: f64 = 3.2;
const DEFAULT_MAX_FAILURES: u32 = 3;

fn runtime_config(layout: Layout) -> scheduler::Config {
    #[allow(unused_mut)] // test-only env overrides below
    let mut cfg = scheduler::Config {
        slot_count: layout.slot_count,
        fps: layout.fps,
        t_dwell_ms: DEFAULT_T_DWELL_MS,
        max_defer_ms: DEFAULT_MAX_DEFER_MS,
        breakeven_s: DEFAULT_BREAKEVEN_S,
        max_failures: DEFAULT_MAX_FAILURES,
    };
    #[cfg(test)]
    {
        if let Some(value) = std::env::var("PV_THUMB_T_DWELL")
            .ok()
            .and_then(|value| value.parse().ok())
        {
            cfg.t_dwell_ms = value;
        }
        if let Some(value) = std::env::var("PV_THUMB_MAX_DEFER")
            .ok()
            .and_then(|value| value.parse().ok())
        {
            cfg.max_defer_ms = value;
        }
        if let Some(value) = std::env::var("PV_THUMB_BREAKEVEN")
            .ok()
            .and_then(|value| value.parse().ok())
        {
            cfg.breakeven_s = value;
        }
        if let Some(value) = std::env::var("PV_THUMB_MAX_FAILURES")
            .ok()
            .and_then(|value| value.parse().ok())
        {
            cfg.max_failures = value;
        }
    }
    cfg
}

/// A live child that produced no frame for this long is hung and is killed.
/// 30 s is well over the worst measured seek-to-first-frame (1123 ms), so a
/// slow seek is never mistaken for a hang.
const STALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// How long a killed child gets to be reaped before it is detached.
const REAP_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// The stall watchdog fires only after a full silent period.
fn stall_expired(silent_for: std::time::Duration) -> bool {
    silent_for >= STALL_TIMEOUT
}

struct ChildSession {
    child: Child,
    frames: std::sync::mpsc::Receiver<(f64, Vec<u8>)>,
    reader: Option<JoinHandle<()>>,
    /// Frames with a PTS before this slot are keyframe lead-in and are dropped
    /// (C2: the first frame after a restart must map to the requested slot).
    min_slot: usize,
    filled_at_start: usize,
}

impl ChildSession {
    fn start(
        context: &DecodeContext,
        cfg: &scheduler::Config,
        state: &scheduler::State,
    ) -> Option<Self> {
        let run = state.child?;
        let (start_s, duration_s) = range_for_gap(state, cfg, run.start_slot, run.end_slot);
        let args = range_args(
            &context.path,
            start_s,
            duration_s,
            context.width,
            context.height,
            context.layout.fps,
            context.threads,
        );
        if std::env::var_os("PV_THUMB_SCHED_PROBE").is_some() {
            eprintln!("SCHED args={:?}", args);
        }
        let mut child = spawn_ffmpeg(&args)?;
        let stdout = match child.stdout.take() {
            Some(stdout) => stdout,
            None => {
                stop(child);
                return None;
            }
        };
        let stderr = child.stderr.take();
        let (tx, rx) = std::sync::mpsc::channel::<(f64, Vec<u8>)>();
        let reader = thread::spawn(move || {
            // showinfo prints one PTS per output frame; pair in order with the
            // JPEG images from stdout. Both pipes close when the child exits.
            let (pts_tx, pts_rx) = std::sync::mpsc::channel::<f64>();
            let pts_thread = stderr.map(|stderr| {
                thread::spawn(move || {
                    use std::io::BufRead;
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        if let Some(pts) = parse_showinfo_pts(&line) {
                            if pts_tx.send(pts).is_err() {
                                break;
                            }
                        }
                    }
                })
            });
            let mut images = JpegReader::new(BufReader::new(stdout));
            while let Some(data) = images.next_image() {
                let Ok(pts) = pts_rx.recv() else { break };
                if tx.send((pts, data)).is_err() {
                    break;
                }
            }
            if let Some(thread) = pts_thread {
                let _ = thread.join();
            }
        });
        #[cfg(test)]
        {
            let live = LIVE_CHILDREN.fetch_add(1, Ordering::Relaxed) + 1;
            MAX_LIVE_CHILDREN.fetch_max(live, Ordering::Relaxed);
        }
        Some(Self {
            child,
            frames: rx,
            reader: Some(reader),
            min_slot: run.start_slot,
            filled_at_start: state.filled_count(),
        })
    }

    /// Kill and reap the child. `forced` marks scheduler-originated stops
    /// (Restart/Cancel/Done), which must never count as decode failures (I5).
    fn finish(mut self, forced: bool) -> (scheduler::ExitKind, usize) {
        let status = match self.child.try_wait() {
            Ok(Some(status)) => Some(status),
            _ => self.kill_and_reap(),
        };
        // Join the reader only once the process is gone (its pipes closed).
        if status.is_some() {
            if let Some(reader) = self.reader.take() {
                let _ = reader.join();
            }
        }
        #[cfg(test)]
        {
            LIVE_CHILDREN.fetch_sub(1, Ordering::Relaxed);
        }
        let kind = if forced {
            scheduler::ExitKind::Killed
        } else {
            match status {
                Some(status) if status.success() => scheduler::ExitKind::Natural,
                Some(_) | None => scheduler::ExitKind::Crashed,
            }
        };
        (kind, self.filled_at_start)
    }

    /// Kill the child and reap it for at most [`REAP_GRACE`]. A process stuck
    /// in an uninterruptible state is detached (never waited on), so the UI
    /// cannot freeze; the reader thread is detached with it.
    fn kill_and_reap(&mut self) -> Option<std::process::ExitStatus> {
        let _ = self.child.kill();
        let deadline = std::time::Instant::now() + REAP_GRACE;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) if std::time::Instant::now() < deadline => {
                    thread::sleep(std::time::Duration::from_millis(10));
                }
                _ => return None,
            }
        }
    }
}

/// Range for a gap: start at the requested slot, extend across filled runs
/// shorter than BREAKEVEN_S (R5/A), then add half a slot of safety margin so a
/// frame cut at the `-t` boundary is never marked unfillable.
fn range_for_gap(
    state: &scheduler::State,
    cfg: &scheduler::Config,
    start: usize,
    end: usize,
) -> (f64, f64) {
    let fps = cfg.fps.max(1) as f64;
    let period = 1.0 / fps;
    let start = start.min(cfg.slot_count.saturating_sub(1));
    let mut last = end.max(start + 1).min(cfg.slot_count);
    loop {
        if last >= cfg.slot_count {
            break;
        }
        let mut run_end = last;
        while run_end < cfg.slot_count
            && state.filled[run_end]
            && !state.unfillable[run_end]
        {
            run_end += 1;
        }
        let run_len = run_end - last;
        if run_len == 0 || (run_len as f64) * period >= cfg.breakeven_s {
            break;
        }
        last = run_end;
        while last < cfg.slot_count && !state.filled[last] && !state.unfillable[last] {
            last += 1;
        }
    }
    let duration = ((last - start) as f64) * period + 0.5 * period;
    (start as f64 * period, duration)
}

/// The single-child runtime: scheduler decides, one ffmpeg child decodes,
/// service stores. No decode on the UI thread, no parallel segments (I1).
fn run_scheduler(
    context: DecodeContext,
    results: Sender<GeneratedFrame>,
    cancel: Arc<AtomicBool>,
    demand: Arc<Demand>,
) {
    use scheduler::{next_action, Action, ChildRun, Event, State};

    let cfg = runtime_config(context.layout);
    let started = std::time::Instant::now();
    let now_ms = || started.elapsed().as_millis() as u64;
    let probe = std::env::var_os("PV_THUMB_SCHED_PROBE").is_some();
    let mut state = State::new(cfg.slot_count);
    // Resume: slots restored from the cache are already decoded, so the first
    // child starts at the gap after them instead of decoding from slot 0.
    for (slot, filled) in context.resume.iter().enumerate().take(cfg.slot_count) {
        state.filled[slot] = *filled;
    }
    let mut session: Option<ChildSession> = None;
    let mut pending = Some(scheduler::resume_action(&state));
    let mut wait_until: Option<scheduler::Ms> = None;
    let mut last_pts: Option<f64> = None;
    let mut last_jpeg: Option<Vec<u8>> = None;
    // Stall watchdog: a live child that stays silent for STALL_TIMEOUT is hung.
    let mut last_frame_at = std::time::Instant::now();
    let mut restart_at: Option<std::time::Instant> = None;
    let mut restart_slot: Option<usize> = None;
    let mut restarts = 0usize;

    fn apply(action: Action, pending: &mut Option<Action>, wait_until: &mut Option<scheduler::Ms>) {
        match action {
            Action::Continue => {}
            Action::WaitUntil(deadline) => *wait_until = Some(deadline),
            other => {
                *pending = Some(other);
                *wait_until = None;
            }
        }
    }

    loop {
        if cancel.load(Ordering::Relaxed) || demand.is_cancelled() {
            if let Some(child) = session.take() {
                child.finish(true);
            }
            #[cfg(test)]
            sched_event("cancel", 0, Some(restarts as u64));
            if probe {
                eprintln!("SCHED exit=cancel restarts={restarts} filled={}/{}", state.filled_count(), cfg.slot_count);
            }
            return;
        }

        // Apply the decision (spawn/kill) before doing any more I/O.
        if let Some(action) = pending.take() {
            let (start_slot, end_slot, is_restart) = match action {
                Action::Restart { slot } => (slot, (slot + 1).min(cfg.slot_count), true),
                Action::SpawnGap { start_slot, end_slot } => (start_slot, end_slot, false),
                Action::Done | Action::Cancel => {
                    if let Some(child) = session.take() {
                        child.finish(true);
                    }
                    #[cfg(test)]
                    sched_event("done", 0, Some(restarts as u64));
                    if probe {
                        eprintln!("SCHED exit=done filled={}/{} unfillable={} restarts={}",
                            state.filled_count(), cfg.slot_count, state.unfillable_count(), restarts);
                    }
                    return;
                }
                Action::Continue | Action::WaitUntil(_) => (usize::MAX, 0, false),
            };
            if start_slot != usize::MAX {
                if let Some(child) = session.take() {
                    child.finish(true);
                }
                if state.child.is_none() {
                    // The first gap covers the whole media; never collapse it
                    // to a single slot just because the scheduler had no run.
                    state.child = Some(ChildRun {
                        start_slot,
                        end_slot: end_slot.max(start_slot + 1).min(cfg.slot_count),
                    });
                }
                session = ChildSession::start(&context, &cfg, &state);
                last_pts = None;
                last_jpeg = None;
                last_frame_at = std::time::Instant::now();
                restart_at = None;
                restart_slot = None;
                #[cfg(test)]
                sched_event("spawn", start_slot, None);
                if is_restart {
                    restarts += 1;
                    restart_at = Some(std::time::Instant::now());
                    restart_slot = Some(start_slot);
                    #[cfg(test)]
                    sched_event("restart", start_slot, None);
                    if probe {
                        eprintln!("SCHED restart slot={start_slot} t_ms={}", now_ms());
                    }
                }
                if session.is_none() {
                    let action = next_action(
                        &mut state,
                        &cfg,
                        Event::ChildExited {
                            made_progress: false,
                            kind: scheduler::ExitKind::Crashed,
                        },
                        now_ms(),
                    );
                    apply(action, &mut pending, &mut wait_until);
                    continue;
                }
            }
        }

        // A pending cursor deadline fires while the current child keeps going.
        if let Some(deadline) = wait_until {
            if now_ms() >= deadline {
                wait_until = None;
                let action = next_action(&mut state, &cfg, Event::Tick, now_ms());
                apply(action, &mut pending, &mut wait_until);
                continue;
            }
        }

        if let Some(child) = session.as_ref() {
            let received = child.frames.recv_timeout(std::time::Duration::from_millis(10));
            match received {
                Ok((pts, data)) => {
                    last_frame_at = std::time::Instant::now();
                    last_pts = Some(pts);
                    last_jpeg = Some(data);
                    // Map the exact PTS: rounding to whole milliseconds first
                    // skips/repeats slots at 30 fps (33.333 ms period).
                    let slot = slot_for_pts(pts, cfg.slot_count, cfg.fps);
                    if let Some(slot) = slot {
                        if slot >= child.min_slot {
                            let before = state.filled_count();
                            let action = next_action(
                                &mut state,
                                &cfg,
                                Event::FrameDecoded { pts },
                                now_ms(),
                            );
                            if state.filled_count() > before {
                                // Record the trace before publishing the frame:
                                // probes observe the channel first, so the
                                // event must already be visible at that point.
                                if let Some(restarted) = restart_at.take() {
                                    let latency = restarted.elapsed().as_millis() as u64;
                                    let measured_slot = restart_slot.take().unwrap_or(slot);
                                    #[cfg(test)]
                                    sched_event("restart_latency", measured_slot, Some(latency));
                                    if probe {
                                        eprintln!(
                                            "SCHED restart_latency_ms={} slot={measured_slot}",
                                            latency
                                        );
                                    }
                                }
                                // First write wins: only a newly filled slot is emitted.
                                if let Some(jpeg) = last_jpeg.clone() {
                                    let _ = results.send(GeneratedFrame {
                                        generation: context.generation,
                                        slot,
                                        width: context.width,
                                        height: context.height,
                                        frame: Frame { data: jpeg },
                                    });
                                }
                            }
                            apply(action, &mut pending, &mut wait_until);
                        }
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    let child = session.take().expect("active child");
                    let run = state.child;
                    let (kind, filled_at_start) = child.finish(false);
                    let made_progress = state.filled_count() > filled_at_start;
                    if probe {
                        eprintln!(
                            "SCHED child_exited kind={kind:?} made_progress={made_progress} last_pts={last_pts:?} run={run:?} filled={}/{}",
                            state.filled_count(), cfg.slot_count
                        );
                    }
                    let action = next_action(
                        &mut state,
                        &cfg,
                        Event::ChildExited { made_progress, kind },
                        now_ms(),
                    );
                    // EOF tail fill: only when the child actually reached its
                    // requested range end or the file end (never on early exit).
                    // Tail fill with the last decoded frame is only valid at
                    // the end of the file. A naturally stopped mid-file gap
                    // must be filled by the next gap, not by a fake stand-in
                    // that would cover slots far beyond the requested range.
                    let at_file_end = run.is_some_and(|r| r.end_slot >= cfg.slot_count);
                    if kind == scheduler::ExitKind::Natural
                        && last_pts.is_some()
                        && at_file_end
                    {
                        let before = state.filled.clone();
                        let eof_action = next_action(
                            &mut state,
                            &cfg,
                            Event::EndOfFile {
                                last_decoded_pts: last_pts,
                            },
                            now_ms(),
                        );
                        if let Some(jpeg) = last_jpeg.clone() {
                            for (slot, filled) in state.filled.iter().enumerate() {
                                if *filled && !before[slot] {
                                    let _ = results.send(GeneratedFrame {
                                        generation: context.generation,
                                        slot,
                                        width: context.width,
                                        height: context.height,
                                        frame: Frame { data: jpeg.clone() },
                                    });
                                }
                            }
                        }
                        apply(eof_action, &mut pending, &mut wait_until);
                    } else {
                        apply(action, &mut pending, &mut wait_until);
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if stall_expired(last_frame_at.elapsed()) {
                        // A hung child never exits, so the failure counter
                        // would never see it. Kill it and account it like a
                        // crash, but as Stalled (more strikes before a slot
                        // is given up).
                        let silent_ms = last_frame_at.elapsed().as_millis();
                        let run = state.child;
                        let child = session.take().expect("active child");
                        let (_, filled_at_start) = child.finish(true);
                        let made_progress = state.filled_count() > filled_at_start;
                        if probe {
                            eprintln!(
                                "SCHED watchdog silent_ms={silent_ms} made_progress={made_progress} run={run:?} filled={}/{}",
                                state.filled_count(), cfg.slot_count
                            );
                        }
                        let action = next_action(
                            &mut state,
                            &cfg,
                            Event::ChildExited {
                                made_progress,
                                kind: scheduler::ExitKind::Stalled,
                            },
                            now_ms(),
                        );
                        apply(action, &mut pending, &mut wait_until);
                    }
                }
            }
            // Cursor can arrive while a child is decoding; the scheduler
            // decides Continue/WaitUntil/Restart.
            let (cursor, cancelled) = demand.wait_next(std::time::Duration::ZERO);
            if cancelled {
                let _ = session.take().map(|child| child.finish(true));
                return;
            }
            if let Some(cursor) = cursor {
                let slot = context.layout.slot_for_time(cursor.time_s);
                let event = if cursor.commit {
                    Event::CursorCommit { slot }
                } else {
                    Event::CursorChanged { slot }
                };
                let action = next_action(&mut state, &cfg, event, now_ms());
                apply(action, &mut pending, &mut wait_until);
            }
        } else {
            let timeout = match wait_until {
                Some(deadline) => std::time::Duration::from_millis(
                    deadline.saturating_sub(now_ms()).clamp(1, 50),
                ),
                None => std::time::Duration::from_millis(50),
            };
            let (cursor, cancelled) = demand.wait_next(timeout);
            if cancelled {
                return;
            }
            if let Some(cursor) = cursor {
                let slot = context.layout.slot_for_time(cursor.time_s);
                let event = if cursor.commit {
                    Event::CursorCommit { slot }
                } else {
                    Event::CursorChanged { slot }
                };
                let action = next_action(&mut state, &cfg, event, now_ms());
                apply(action, &mut pending, &mut wait_until);
            }
        }

        if state.is_done() && session.is_none() {
            #[cfg(test)]
            sched_event("done", 0, Some(restarts as u64));
            if probe {
                eprintln!("SCHED exit=done filled={}/{} unfillable={} restarts={}",
                    state.filled_count(), cfg.slot_count, state.unfillable_count(), restarts);
            }
            return;
        }
    }
}

/// Pure gap-scheduler for storyboard generation (Phase 2a).
///
/// Deterministic and I/O-free; `run_scheduler` drives it with real events and
/// owns the single ffmpeg child.
pub mod scheduler {
    use std::collections::BTreeMap;

    /// Milliseconds since an arbitrary monotonic origin (test-friendly time).
    pub type Ms = u64;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ExitKind {
        /// Child stopped at its requested range end / EOF naturally.
        Natural,
        /// Scheduler killed it (restart/cancel). Must NOT count as failure.
        Killed,
        /// Non-zero exit or spawn failure. Counts as no-progress when applicable.
        Crashed,
        /// Stall watchdog killed it after a long silence. Counts as no
        /// progress, but needs more strikes than a crash before a slot is
        /// given up (a very slow seek must not lose a thumbnail forever).
        Stalled,
    }

    /// A stalled child is retried this many times longer than a crashing one.
    const STALL_FAILURE_FACTOR: u32 = 2;

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub enum Event {
        CursorChanged { slot: usize },
        CursorCommit { slot: usize },
        FrameDecoded { pts: f64 },
        ChildExited { made_progress: bool, kind: ExitKind },
        /// End of file observed. `last_decoded_pts` is the exact PTS (seconds)
        /// of the last decoded frame (if any); used to fill the tail when EOF
        /// was reached before the nominal last slot (file shorter / rounding).
        EndOfFile { last_decoded_pts: Option<f64> },
        /// Wake-up tick (e.g. WaitUntil deadline reached).
        Tick,
        Cancel,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ChildRun {
        pub start_slot: usize,
        /// Exclusive end slot (the gap range limit at spawn time).
        pub end_slot: usize,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Action {
        Continue,
        /// Wait until the given deadline (scheduler should wake then).
        WaitUntil(Ms),
        /// Kill current child (if any) and spawn a new child starting at `slot`.
        Restart { slot: usize },
        /// Spawn a child for the given gap range [start_slot, end_slot).
        SpawnGap { start_slot: usize, end_slot: usize },
        /// All slots filled or unfillable; no child should run.
        Done,
        /// Cancel: kill child and exit.
        Cancel,
    }

    #[derive(Debug, Clone, PartialEq)]
    pub struct Config {
        pub slot_count: usize,
        /// Frames per second of the slot grid (slots are 1/fps seconds).
        pub fps: u32,
        /// Dwell debounce in ms before restarting on hover.
        pub t_dwell_ms: Ms,
        /// Max defer while hovering continuously over missing slots.
        pub max_defer_ms: Ms,
        /// Break-even distance (video seconds). Within this, keep decoding.
        pub breakeven_s: f64,
        /// Failure count before a frontier slot becomes unfillable.
        pub max_failures: u32,
    }

    #[derive(Debug, Clone, PartialEq)]
    pub struct State {
        pub filled: Vec<bool>,
        pub unfillable: Vec<bool>,
        pub frontier_failures: BTreeMap<usize, u32>,
        /// PTS of the last decoded frame (video seconds).
        pub decode_pos: Option<f64>,
        pub child: Option<ChildRun>,
        pub cursor_slot: Option<usize>,
        pub cursor_changed_at: Option<Ms>,
        /// First time cursor entered a missing slot that was not Continued.
        pub pending_since: Option<Ms>,
    }

    impl State {
        pub fn new(slot_count: usize) -> Self {
            Self {
                filled: vec![false; slot_count],
                unfillable: vec![false; slot_count],
                frontier_failures: BTreeMap::new(),
                decode_pos: None,
                child: None,
                cursor_slot: None,
                cursor_changed_at: None,
                pending_since: None,
            }
        }

        pub fn filled_count(&self) -> usize {
            self.filled.iter().filter(|&&v| v).count()
        }

        pub fn unfillable_count(&self) -> usize {
            self.unfillable.iter().filter(|&&v| v).count()
        }

        pub fn is_done(&self) -> bool {
            let total = self.filled.len();
            total == 0 || self.filled_count() + self.unfillable_count() >= total
        }

        pub fn slot_time_s(&self, slot: usize, fps: u32) -> f64 {
            slot as f64 / fps.max(1) as f64
        }

        fn is_missing(&self, slot: usize) -> bool {
            slot < self.filled.len() && !self.filled[slot] && !self.unfillable[slot]
        }
    }

    fn clamp_slot(slot: usize, slot_count: usize) -> Option<usize> {
        if slot_count == 0 { return None; }
        Some(slot.min(slot_count - 1))
    }

    /// Find first missing (fillable gap) slot at/after `from`, else None.
    pub fn next_gap_start(state: &State, from: usize) -> Option<usize> {
        let n = state.filled.len();
        if n == 0 { return None; }
        let start = from.min(n.saturating_sub(1));
        (start..n).find(|&s| state.is_missing(s))
    }

    /// Find earliest missing slot in whole range.
    pub fn earliest_gap_start(state: &State) -> Option<usize> {
        next_gap_start(state, 0)
    }

    /// End (exclusive) of contiguous gap starting at `start` (missing slots only).
    pub fn gap_end(state: &State, start: usize) -> usize {
        let n = state.filled.len();
        let mut end = start;
        while end < n && state.is_missing(end) {
            end += 1;
        }
        end
    }

    /// First action for a (possibly resumed) storyboard: continue at the gap
    /// after the last filled slot, else at the earliest gap. With nothing
    /// filled this is the whole-media spawn.
    pub fn resume_action(state: &State) -> Action {
        if state.is_done() {
            return Action::Done;
        }
        let last = state.filled.iter().rposition(|filled| *filled).unwrap_or(0);
        let start = next_gap_start(state, last)
            .or_else(|| earliest_gap_start(state))
            .unwrap_or(0);
        Action::SpawnGap {
            start_slot: start,
            end_slot: gap_end(state, start),
        }
    }

    /// Gap that contains `slot` (missing). Returns (start,end) or None.
    pub fn gap_containing(state: &State, slot: usize) -> Option<(usize, usize)> {
        if !state.is_missing(slot) { return None; }
        let mut start = slot;
        while start > 0 && state.is_missing(start - 1) { start -= 1; }
        Some((start, gap_end(state, start)))
    }

    /// First missing slot in a range [start,end).
    pub fn first_missing_in_range(state: &State, start: usize, end: usize) -> Option<usize> {
        (start..end.min(state.filled.len())).find(|&s| state.is_missing(s))
    }

    fn mark_filled(state: &mut State, slot: usize) {
        if slot < state.filled.len() && !state.filled[slot] && !state.unfillable[slot] {
            state.filled[slot] = true;
            state.frontier_failures.remove(&slot);
        }
    }

    fn child_covers_cursor_near(state: &State, cfg: &Config, cursor: usize) -> bool {
        let Some(child) = state.child else { return false; };
        if cursor < child.start_slot || cursor >= child.end_slot { return false; }
        let Some(decode_pos) = state.decode_pos else {
            // No progress known yet: only "near" if cursor is at/before start.
            return cursor == child.start_slot;
        };
        let cursor_t = state.slot_time_s(cursor, cfg.fps);
        (cursor_t - decode_pos) <= cfg.breakeven_s
    }

    fn pick_gap_spawn(state: &State, cfg: &Config) -> Option<(usize, usize)> {
        if state.is_done() { return None; }
        // (1) gap containing cursor -> start at cursor slot.
        if let Some(cursor) = state.cursor_slot {
            if let Some((_start, end)) = gap_containing(state, cursor) {
                return Some((cursor, end));
            }
        }
        // (2) gap at/after decode_pos -> start at gap start.
        let from = state.decode_pos
            .map(|p| (p * cfg.fps as f64 + 1e-6).floor() as usize)
            .unwrap_or(0);
        if let Some(start) = next_gap_start(state, from) {
            let end = gap_end(state, start);
            return Some((start, end));
        }
        // (3) earliest gap -> start at gap start.
        if let Some(start) = earliest_gap_start(state) {
            let end = gap_end(state, start);
            return Some((start, end));
        }
        None
    }

    /// Pure decision function. Mutates `state` only with scheduler-owned state
    /// (timestamps, pending_since, filled/unfillable bookkeeping on frame/exit)
    /// and returns the action to take.
    pub fn next_action(state: &mut State, cfg: &Config, event: Event, now: Ms) -> Action {
        match event {
            Event::Cancel => {
                state.child = None;
                state.pending_since = None;
                Action::Cancel
            }
            Event::CursorChanged { slot } => {
                let slot = match clamp_slot(slot, state.filled.len()) { Some(s) => s, None => return Action::Done };
                state.cursor_slot = Some(slot);
                state.cursor_changed_at = Some(now); // always, even when Continue
                if !state.is_missing(slot) {
                    state.pending_since = None;
                    return Action::Continue;
                }
                if child_covers_cursor_near(state, cfg, slot) {
                    state.pending_since = None;
                    return Action::Continue;
                }
                let pending = *state.pending_since.get_or_insert(now);
                let changed = state.cursor_changed_at.unwrap_or(now);
                let dwell = changed.saturating_add(cfg.t_dwell_ms);
                let max_defer = pending.saturating_add(cfg.max_defer_ms);
                let deadline = dwell.min(max_defer);
                if now >= deadline {
                    state.pending_since = None;
                    state.child = Some(ChildRun { start_slot: slot, end_slot: gap_end(state, slot).max(slot + 1) });
                    return Action::Restart { slot };
                }
                Action::WaitUntil(deadline)
            }
            Event::CursorCommit { slot } => {
                let slot = match clamp_slot(slot, state.filled.len()) { Some(s) => s, None => return Action::Done };
                state.cursor_slot = Some(slot);
                state.cursor_changed_at = Some(now);
                state.pending_since = None;
                if !state.is_missing(slot) {
                    return Action::Continue;
                }
                state.child = Some(ChildRun { start_slot: slot, end_slot: gap_end(state, slot).max(slot + 1) });
                Action::Restart { slot }
            }
            Event::FrameDecoded { pts } => {
                if let Some(slot) = super::slot_for_pts(pts, state.filled.len(), cfg.fps) {
                    mark_filled(state, slot);
                    state.decode_pos = Some(pts);
                }
                if state.is_done() {
                    state.child = None;
                    Action::Done
                } else {
                    Action::Continue
                }
            }
            Event::ChildExited { made_progress, kind } => {
                let old_child = state.child.take();
                if kind != ExitKind::Killed {
                    if !made_progress {
                        if let Some(child) = old_child {
                            if let Some(frontier) = first_missing_in_range(state, child.start_slot, child.end_slot) {
                                let count = state.frontier_failures.entry(frontier).or_insert(0);
                                *count += 1;
                                let limit = if kind == ExitKind::Stalled {
                                    cfg.max_failures.saturating_mul(STALL_FAILURE_FACTOR)
                                } else {
                                    cfg.max_failures
                                };
                                if *count >= limit {
                                    state.unfillable[frontier] = true;
                                    state.frontier_failures.remove(&frontier);
                                }
                            }
                        }
                    } else {
                        // progress was made; clear failures for slots that got filled is handled by mark_filled
                    }
                }
                // After exit, if cursor is pending and due, prefer cursor gap (rule 5(1)).
                if let Some(cursor) = state.cursor_slot {
                    if state.is_missing(cursor) {
                        if let Some(pending) = state.pending_since {
                            let changed = state.cursor_changed_at.unwrap_or(pending);
                            let deadline = changed.saturating_add(cfg.t_dwell_ms).min(pending.saturating_add(cfg.max_defer_ms));
                            if now >= deadline {
                                state.pending_since = None;
                                state.child = Some(ChildRun { start_slot: cursor, end_slot: gap_end(state, cursor).max(cursor + 1) });
                                return Action::Restart { slot: cursor };
                            }
                            return Action::WaitUntil(deadline);
                        }
                    }
                }
                if state.is_done() {
                    return Action::Done;
                }
                match pick_gap_spawn(state, cfg) {
                    Some((start, end)) => {
                        state.child = Some(ChildRun { start_slot: start, end_slot: end.max(start + 1) });
                        if Some(start) == state.cursor_slot {
                            Action::Restart { slot: start }
                        } else {
                            Action::SpawnGap { start_slot: start, end_slot: end.max(start + 1) }
                        }
                    }
                    None => {
                        state.child = None;
                        Action::Done
                    }
                }
            }
            Event::EndOfFile { last_decoded_pts } => {
                // Treat like a natural exit with no child range info; pick next gap.
                state.child = None;
                if let Some(pts) = last_decoded_pts {
                    if let Some(last_slot) = super::slot_for_pts(pts, state.filled.len(), cfg.fps) {
                        // Fill tail slots that are beyond last decoded slot but within
                        // the nominal range when we've reached EOF (last frame stands in).
                        // Only fill slots after last_slot up to end of file range.
                        let mut s = last_slot + 1;
                        while s < state.filled.len() {
                            if state.is_missing(s) {
                                // mark as filled by last-frame stand-in
                                state.filled[s] = true;
                                state.frontier_failures.remove(&s);
                            }
                            s += 1;
                        }
                        state.decode_pos = Some(pts);
                    }
                }
                if state.is_done() { return Action::Done; }
                match pick_gap_spawn(state, cfg) {
                    Some((start, end)) => {
                        state.child = Some(ChildRun { start_slot: start, end_slot: end.max(start + 1) });
                        if Some(start) == state.cursor_slot {
                            Action::Restart { slot: start }
                        } else {
                            Action::SpawnGap { start_slot: start, end_slot: end.max(start + 1) }
                        }
                    }
                    None => Action::Done,
                }
            }
            Event::Tick => {
                // Wake: if cursor is pending and deadline reached, restart.
                if let Some(cursor) = state.cursor_slot {
                    if state.is_missing(cursor) {
                        if let Some(pending) = state.pending_since {
                            let changed = state.cursor_changed_at.unwrap_or(pending);
                            let deadline = changed.saturating_add(cfg.t_dwell_ms).min(pending.saturating_add(cfg.max_defer_ms));
                            if now >= deadline {
                                state.pending_since = None;
                                state.child = Some(ChildRun { start_slot: cursor, end_slot: gap_end(state, cursor).max(cursor + 1) });
                                return Action::Restart { slot: cursor };
                            }
                            return Action::WaitUntil(deadline);
                        }
                    }
                }
                if state.is_done() { return Action::Done; }
                // No pending cursor action; if no child, pick next gap.
                if state.child.is_none() {
                    if let Some((start, end)) = pick_gap_spawn(state, cfg) {
                        state.child = Some(ChildRun { start_slot: start, end_slot: end.max(start + 1) });
                        return Action::SpawnGap { start_slot: start, end_slot: end.max(start + 1) };
                    }
                }
                Action::Continue
            }
        }
    }
}

/// PTS printed by ffmpeg's showinfo filter (`pts_time:12.345`).
pub fn parse_showinfo_pts(line: &str) -> Option<f64> {
    let rest = line.split("pts_time:").nth(1)?;
    let number: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    number.parse().ok()
}

/// Slot whose interval contains a frame PTS on the layout grid.
pub fn slot_for_pts(pts: f64, slot_count: usize, fps: u32) -> Option<usize> {
    if !pts.is_finite() || pts < 0.0 || slot_count == 0 || fps == 0 {
        return None;
    }
    // fps-filtered PTS land on the slot grid; showinfo prints 7 decimals, so
    // allow a small grid-rounding epsilon (0.0333333 * 30 -> 1.0) while keeping
    // floor semantics for PTS inside a slot interval.
    let slot = (pts * fps as f64 + 1e-4).floor() as usize;
    (slot < slot_count).then_some(slot)
}

/// ffmpeg arguments for a ranged decode (gap scheduler child).
/// Seeks to `start_s` (keyframe seek) and decodes for at most `duration_s`.
/// Absolute PTS (copyts) are printed by showinfo so each output frame can be
/// mapped to its exact slot.
pub fn range_args(
    input: &str,
    start_s: f64,
    duration_s: f64,
    width: usize,
    height: usize,
    fps: u32,
    threads: usize,
) -> Vec<String> {
    let filter = format!("fps={fps},{},showinfo", scale_filter(width, height));
    [
        "-nostdin".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "info".to_string(),
        "-threads".to_string(),
        threads.clamp(1, MAX_DECODE_THREADS).to_string(),
        // Accurate seek: ffmpeg decodes the keyframe lead-in but discards it,
        // so the first emitted PTS is exactly the requested start slot and
        // `-t` is measured from that start (verified on SSOT, GOP 250).
        "-ss".to_string(),
        format!("{start_s:.3}"),
        "-t".to_string(),
        format!("{duration_s:.3}"),
        "-copyts".to_string(),
        "-i".to_string(),
        format!("file:{input}"),
        "-map".to_string(),
        "0:v:0".to_string(),
        "-an".to_string(),
        "-sn".to_string(),
        "-dn".to_string(),
        "-vf".to_string(),
        filter,
        "-c:v".to_string(),
        "mjpeg".to_string(),
        "-q:v".to_string(),
        "5".to_string(),
        "-f".to_string(),
        "image2pipe".to_string(),
        "pipe:1".to_string(),
    ].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storyboard::policy::Range;

    #[test]
    fn filter_matches_the_frame_size_without_padding() {
        let filter = scale_filter(120, 90);
        assert_eq!(filter, "scale=iw*sar:ih,setsar=1,scale=120:90");
        assert!(!filter.contains("pad="));
        assert!(filter.contains("setsar=1"));
    }

    #[test]
    fn frame_rate_is_parsed_from_ffprobe() {
        assert_eq!(parse_frame_rate("24/1\n"), Some(24.0));
        assert!((parse_frame_rate("30000/1001").unwrap() - 29.97).abs() < 0.01);
        assert_eq!(parse_frame_rate("60"), Some(60.0));
        assert_eq!(parse_frame_rate("0/1"), None);
        assert_eq!(parse_frame_rate(""), None);
    }

    #[test]
    fn ffprobe_csv_gives_the_display_size() {
        assert_eq!(parse_probe_csv("1920,1080,1:1\n"), Some((1920.0, 1080.0)));
        // Non-square pixels are honored.
        assert_eq!(parse_probe_csv("720,480,4:3"), Some((960.0, 480.0)));
        // Missing/invalid SAR means square pixels.
        assert_eq!(parse_probe_csv("640,480\n"), Some((640.0, 480.0)));
        assert_eq!(parse_probe_csv("640,480,N/A"), Some((640.0, 480.0)));
        assert_eq!(parse_probe_csv("0,480,1:1"), None);
        assert_eq!(parse_probe_csv(""), None);
    }


    #[test]
    fn cancelling_demand_wakes_a_parked_worker() {
        // Regression: cancel() joined the generator while its thread was
        // parked on the condvar forever -> UI deadlock on media change.
        let demand = Arc::new(Demand::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let waiter = demand.clone();
        std::thread::spawn(move || {
            let _ = tx.send(waiter.wait_next(std::time::Duration::from_secs(60)));
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        demand.cancel();
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(2)),
            Ok((None, true)),
            "the waiter must wake and exit on cancel"
        );
    }

    #[test]
    fn jpeg_stream_is_split_into_complete_images() {
        // Two fake JPEGs; the second contains a stuffed 0xff 0x00 byte.
        let stream = [
            0xff, 0xd8, 1, 2, 0xff, 0xd9, // first image
            0xff, 0xd8, 3, 0xff, 0x00, 4, 0xff, 0xd9, // second image
        ];
        let mut reader = JpegReader::new(std::io::Cursor::new(stream.to_vec()));
        assert_eq!(
            reader.next_image(),
            Some(vec![0xff, 0xd8, 1, 2, 0xff, 0xd9])
        );
        assert_eq!(
            reader.next_image(),
            Some(vec![0xff, 0xd8, 3, 0xff, 0x00, 4, 0xff, 0xd9])
        );
        assert_eq!(reader.next_image(), None);
    }

    #[test]
    fn showinfo_pts_are_parsed() {
        let line = "[Parsed_showinfo_3 @ 0x1] n:0 pts:51000000 pts_time:10.2 \
                    duration:3333 s:160x90 i:P";
        assert_eq!(parse_showinfo_pts(line), Some(10.2));
        assert_eq!(parse_showinfo_pts("no pts here"), None);
    }

    #[test]
    fn stall_watchdog_needs_a_full_silent_period() {
        // The worst measured seek-to-first-frame is far below the timeout.
        assert!(!stall_expired(std::time::Duration::from_millis(1123)));
        assert!(!stall_expired(STALL_TIMEOUT - std::time::Duration::from_millis(1)));
        assert!(stall_expired(STALL_TIMEOUT));
        assert!(stall_expired(STALL_TIMEOUT + std::time::Duration::from_secs(10)));
    }

    #[test]
    fn a_killed_child_is_reaped_within_the_grace() {
        LIVE_CHILDREN.fetch_add(1, Ordering::Relaxed);
        let child = Command::new("sleep").arg("60").spawn().expect("sleep");
        let (_tx, frames) = std::sync::mpsc::channel();
        let session = ChildSession {
            child,
            frames,
            reader: None,
            min_slot: 0,
            filled_at_start: 0,
        };
        let started = std::time::Instant::now();
        let (kind, _) = session.finish(true);
        assert_eq!(kind, scheduler::ExitKind::Killed);
        assert!(
            started.elapsed() < REAP_GRACE,
            "reap must be bounded, not wait() forever"
        );
    }

    #[test]
    fn pts_maps_to_its_exact_slot() {
        let step = 1.0 / 3.0;
        assert_eq!(slot_for_pts(0.0, 100, 3), Some(0));
        assert_eq!(slot_for_pts(step - 0.001, 100, 3), Some(0));
        assert_eq!(slot_for_pts(step, 100, 3), Some(1));
        assert_eq!(slot_for_pts(step * 3.0, 100, 3), Some(3));
        assert_eq!(slot_for_pts(step * 3.0 + step * 0.9, 100, 3), Some(3));
        assert_eq!(slot_for_pts(10.2, 100, 3), Some(30));
        assert_eq!(slot_for_pts(step * 100.0, 100, 3), None);
        assert_eq!(slot_for_pts(-1.0, 100, 3), None);
        assert_eq!(slot_for_pts(f64::NAN, 100, 3), None);
    }

    #[test]
    fn range_args_start_at_requested_slot_and_cover_the_gap() {
        // fps=3, gap [20,26) -> start 6.667s, duration 6/3 + 0.5/3 = 2.167s.
        let args = range_args("/media/movie.mkv", 20.0 / 3.0, 2.167, 160, 90, 3, 3);
        assert!(args.windows(2).any(|pair| pair == ["-ss", "6.667"]));
        assert!(args.windows(2).any(|pair| pair == ["-t", "2.167"]));
        // The configured decoder thread count reaches the child.
        assert!(args.windows(2).any(|pair| pair == ["-threads", "3"]));
        assert!(args.contains(&"-copyts".to_string()));
        // Accurate seek keeps the first emitted PTS on the requested slot;
        // noaccurate_seek would shift the range onto the preceding keyframe.
        assert!(!args.contains(&"-noaccurate_seek".to_string()));
        let filter = args
            .windows(2)
            .find(|pair| pair[0] == "-vf")
            .map(|pair| pair[1].clone())
            .unwrap();
        assert!(filter.ends_with(",showinfo"));
    }

    #[test]
    fn range_for_gap_merges_short_filled_runs_and_adds_half_slot() {
        use super::scheduler::{Config, State};
        let cfg = Config {
            slot_count: 20,
            fps: 3,
            t_dwell_ms: 80,
            max_defer_ms: 300,
            breakeven_s: 2.0, // 6 slots at 3 fps
            max_failures: 3,
        };
        let mut state = State::new(cfg.slot_count);
        // Gap [2,4), filled run [4,7) is 1s < 2s -> merge through gap [7,9).
        for slot in [4, 5, 6] {
            state.filled[slot] = true;
        }
        // A long filled run after the next gap stops the merge.
        for slot in state.filled.iter_mut().skip(9) {
            *slot = true;
        }
        let (start_s, duration_s) = range_for_gap(&state, &cfg, 2, 4);
        assert!((start_s - 2.0 / 3.0).abs() < 1e-6);
        assert!((duration_s - (7.5 / 3.0)).abs() < 1e-6, "start=slot 2, end=slot 9 + half slot");
    }

    #[test]
    #[ignore = "manual probe: needs PV_THUMB_PROBE=<media file> and PV_THUMB_DURATION=<ms>"]
    fn probe_layout_matches_generated_slots() {
        let path = std::env::var("PV_THUMB_PROBE").expect("set PV_THUMB_PROBE");
        let duration_ms: u64 = std::env::var("PV_THUMB_DURATION")
            .ok()
            .and_then(|value| value.parse().ok())
            .expect("set PV_THUMB_DURATION");
        let source_fps = probe_source_fps(&path);
        let layout = Layout::for_media(duration_ms, source_fps);
        eprintln!(
            "source {source_fps:?} fps -> storyboard {} fps, {} slots for {} ms",
            layout.fps, layout.slot_count, duration_ms
        );
        let (tx, rx) = std::sync::mpsc::channel();
        let mut generator = Generator::spawn(
            GenerateRequest {
                generation: Generation(1),
                path,
                layout,
            },
            tx,
        );
        let mut slots = std::collections::HashSet::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while std::time::Instant::now() < deadline && slots.len() < layout.slot_count {
            match rx.recv_timeout(std::time::Duration::from_millis(500)) {
                Ok(frame) => {
                    assert!(frame.slot < layout.slot_count, "slot out of range");
                    slots.insert(frame.slot);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        generator.cancel();
        eprintln!("distinct slots: {} / {}", slots.len(), layout.slot_count);
        assert_eq!(slots.len(), layout.slot_count, "every theoretical slot exists");
    }

    #[test]
    #[ignore = "manual probe: needs PV_THUMB_PROBE=<media file>"]
    fn probe_generator_produces_frames_and_cancels() {
        let path = std::env::var("PV_THUMB_PROBE").expect("set PV_THUMB_PROBE");
        let duration_ms = std::env::var("PV_THUMB_DURATION")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(20_000);
        let layout = Layout::for_duration(duration_ms);
        let (tx, rx) = std::sync::mpsc::channel();
        let mut generator = Generator::spawn(
            GenerateRequest {
                generation: Generation(1),
                path,
                layout,
            },
            tx,
        );
        let first = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("a frame arrives");
        assert_eq!(first.generation, Generation(1));
        eprintln!("first frame {}x{} at slot {}", first.width, first.height, first.slot);
        assert!(first.frame.data.starts_with(&[0xff, 0xd8]), "JPEG SOI");
        assert!(first.frame.data.ends_with(&[0xff, 0xd9]), "JPEG EOI");
        // (Bisection order is covered by the pure coarse_slots test; a
        // single-keyframe file cannot fill every coarse point.)
        assert!(first.slot < layout.slot_count);
        // Warm-up metric: how many slots exist after 5 s.
        let warm = std::time::Instant::now();
        let mut count = 1;
        while warm.elapsed() < std::time::Duration::from_secs(5) {
            if rx.recv_timeout(std::time::Duration::from_millis(200)).is_ok() {
                count += 1;
            }
        }
        eprintln!("frames within 5 s: {count}");
        // Demand-first: a far position is served before the sequential pass
        // reaches it (meaningful on media longer than the first window).
        let demand_time: f64 = std::env::var("PV_THUMB_DEMAND")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(15.0);
        generator.demand(demand_time);
        let demand_start = std::time::Instant::now();
        let mut served = None;
        while demand_start.elapsed() < std::time::Duration::from_secs(5) {
            let Ok(frame) = rx.recv_timeout(std::time::Duration::from_millis(200)) else {
                continue;
            };
            if frame.slot as f64 >= demand_time * layout.fps as f64 {
                served = Some(demand_start.elapsed());
                break;
            }
        }
        eprintln!("demand window served in {served:?}");
        assert!(served.is_some(), "the demanded window must be filled");
        let started = std::time::Instant::now();
        generator.cancel();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "cancel must kill and reap ffmpeg"
        );
    }

    fn test_cfg() -> super::scheduler::Config {
        super::scheduler::Config {
            slot_count: 10,
            fps: 1,
            t_dwell_ms: 80,
            max_defer_ms: 300,
            breakeven_s: 2.0,
            max_failures: 3,
        }
    }

    #[test]
    fn scheduler_resume_starts_after_the_last_filled_slot() {
        use super::scheduler::{resume_action, Action, State};
        // Nothing cached: the whole media.
        let mut st = State::new(10);
        assert_eq!(resume_action(&st), Action::SpawnGap { start_slot: 0, end_slot: 10 });
        // A forward pass stopped at slot 5: continue there, never at 0.
        st.filled[..5].fill(true);
        assert_eq!(resume_action(&st), Action::SpawnGap { start_slot: 5, end_slot: 10 });
        // Holes before the frontier are not lost: they win once nothing is
        // left after the last filled slot.
        st.filled[8] = true;
        assert_eq!(resume_action(&st), Action::SpawnGap { start_slot: 9, end_slot: 10 });
        st.filled[9] = true;
        // The remaining hole is [5, 8) (slot 8 is filled).
        assert_eq!(resume_action(&st), Action::SpawnGap { start_slot: 5, end_slot: 8 });
        // Everything cached: done, no child.
        st.filled.fill(true);
        assert_eq!(resume_action(&st), Action::Done);
    }

    #[test]
    fn scheduler_stall_needs_more_strikes_than_a_crash() {
        use super::scheduler::{next_action, ChildRun, Event, ExitKind, State};
        let mut cfg = test_cfg();
        cfg.slot_count = 1;
        cfg.max_failures = 3;
        let mut st = State::new(1);
        for i in 0..3 {
            st.child = Some(ChildRun { start_slot: 0, end_slot: 1 });
            let _ = next_action(&mut st, &cfg, Event::ChildExited { made_progress: false, kind: ExitKind::Stalled }, i);
        }
        assert!(!st.unfillable[0], "N stalls must not lose the slot");
        for i in 0..3 {
            st.child = Some(ChildRun { start_slot: 0, end_slot: 1 });
            let _ = next_action(&mut st, &cfg, Event::ChildExited { made_progress: false, kind: ExitKind::Stalled }, 10 + i);
        }
        assert!(st.unfillable[0], "2N stalls give up the slot");
    }

    #[test]
    fn scheduler_cursor_in_filled_is_noop() {
        use super::scheduler::{next_action, Action, Event, State};
        let mut st = State::new(10);
        st.filled[3] = true;
        let a = next_action(&mut st, &test_cfg(), Event::CursorChanged { slot: 3 }, 100);
        assert_eq!(a, Action::Continue);
        assert_eq!(st.pending_since, None);
        assert_eq!(st.cursor_changed_at, Some(100));
    }

    #[test]
    fn scheduler_cursor_in_unfillable_is_noop() {
        use super::scheduler::{next_action, Action, Event, State};
        let mut st = State::new(10);
        st.unfillable[4] = true;
        let a = next_action(&mut st, &test_cfg(), Event::CursorChanged { slot: 4 }, 100);
        assert_eq!(a, Action::Continue);
        assert_eq!(st.pending_since, None);
    }

    #[test]
    fn scheduler_child_covers_cursor_near_continues() {
        use super::scheduler::{next_action, Action, ChildRun, Event, State};
        let mut st = State::new(10);
        st.child = Some(ChildRun { start_slot: 0, end_slot: 10 });
        st.decode_pos = Some(3.0);
        let a = next_action(&mut st, &test_cfg(), Event::CursorChanged { slot: 4 }, 100);
        assert_eq!(a, Action::Continue);
        assert_eq!(st.pending_since, None);
        assert_eq!(st.cursor_changed_at, Some(100));
    }

    #[test]
    fn scheduler_child_covers_cursor_far_waits_then_restarts() {
        use super::scheduler::{next_action, Action, ChildRun, Event, State};
        let mut cfg = test_cfg();
        cfg.breakeven_s = 2.0;
        let mut st = State::new(20);
        st.child = Some(ChildRun { start_slot: 0, end_slot: 20 });
        st.decode_pos = Some(1.0);
        let a = next_action(&mut st, &cfg, Event::CursorChanged { slot: 8 }, 1000);
        assert_eq!(a, Action::WaitUntil(1080));
        assert_eq!(st.pending_since, Some(1000));
        assert_eq!(st.cursor_changed_at, Some(1000));
        let a2 = next_action(&mut st, &cfg, Event::Tick, 1079);
        assert_eq!(a2, Action::WaitUntil(1080));
        let a3 = next_action(&mut st, &cfg, Event::Tick, 1080);
        assert_eq!(a3, Action::Restart { slot: 8 });
        assert_eq!(st.pending_since, None);
    }

    #[test]
    fn scheduler_startup_far_restarts_after_dwell() {
        use super::scheduler::{next_action, Action, ChildRun, Event, State};
        let mut cfg = test_cfg();
        cfg.slot_count = 600;
        let mut st = State::new(600);
        st.child = Some(ChildRun { start_slot: 0, end_slot: 600 });
        st.decode_pos = Some(30.0);
        let a = next_action(&mut st, &cfg, Event::CursorChanged { slot: 480 }, 0);
        assert_eq!(a, Action::WaitUntil(80));
        let a2 = next_action(&mut st, &cfg, Event::Tick, 80);
        assert_eq!(a2, Action::Restart { slot: 480 });
    }

    #[test]
    fn scheduler_cursor_outside_child_range_waits_then_restarts() {
        use super::scheduler::{next_action, Action, ChildRun, Event, State};
        let mut st = State::new(20);
        st.child = Some(ChildRun { start_slot: 0, end_slot: 5 });
        st.decode_pos = Some(2.0);
        let a = next_action(&mut st, &test_cfg(), Event::CursorChanged { slot: 10 }, 500);
        assert_eq!(a, Action::WaitUntil(580));
        let a2 = next_action(&mut st, &test_cfg(), Event::Tick, 580);
        assert_eq!(a2, Action::Restart { slot: 10 });
    }

    #[test]
    fn scheduler_pending_since_cleared_when_cursor_enters_filled() {
        use super::scheduler::{next_action, Action, ChildRun, Event, State};
        let mut st = State::new(20);
        st.child = Some(ChildRun { start_slot: 0, end_slot: 20 });
        st.decode_pos = Some(1.0);
        st.filled[10] = true;
        let a = next_action(&mut st, &test_cfg(), Event::CursorChanged { slot: 15 }, 0);
        assert!(matches!(a, Action::WaitUntil(_)));
        assert_eq!(st.pending_since, Some(0));
        let a2 = next_action(&mut st, &test_cfg(), Event::CursorChanged { slot: 10 }, 20);
        assert_eq!(a2, Action::Continue);
        assert_eq!(st.pending_since, None);
    }

    #[test]
    fn scheduler_fast_scan_under_dwell_no_restart() {
        use super::scheduler::{next_action, Action, Event, State};
        let mut cfg = test_cfg();
        cfg.t_dwell_ms = 80;
        cfg.max_defer_ms = 300;
        let mut st = State::new(100);
        let mut restarts = 0usize;
        let mut now = 0u64;
        for slot in 0..20 {
            let a = next_action(&mut st, &cfg, Event::CursorChanged { slot }, now);
            match a {
                Action::Restart { .. } => restarts += 1,
                Action::WaitUntil(_) | Action::Continue => {}
                other => panic!("unexpected {other:?}"),
            }
            now += 10;
        }
        assert_eq!(restarts, 0, "fast scan must not restart while moving");
        assert!(st.pending_since.is_some());
    }

    #[test]
    fn scheduler_fast_scan_then_stop_restarts_once() {
        use super::scheduler::{next_action, Action, Event, State};
        let mut cfg = test_cfg();
        cfg.t_dwell_ms = 80;
        cfg.max_defer_ms = 1000;
        let mut st = State::new(100);
        let mut now = 0u64;
        for slot in 0..10 {
            let _ = next_action(&mut st, &cfg, Event::CursorChanged { slot }, now);
            now += 10;
        }
        let a = next_action(&mut st, &cfg, Event::Tick, now + 80);
        assert_eq!(a, Action::Restart { slot: 9 });
    }

    #[test]
    fn scheduler_slow_scan_max_defer_fires() {
        use super::scheduler::{next_action, Action, Event, State};
        let mut cfg = test_cfg();
        cfg.t_dwell_ms = 80;
        cfg.max_defer_ms = 300;
        let mut st = State::new(100);
        let mut now = 0u64;
        for slot in 0..4 { // 0,100,200,300
            let a = next_action(&mut st, &cfg, Event::CursorChanged { slot }, now);
            if let Action::Restart { .. } = a {
                assert_eq!(now, 300);
                assert_eq!(slot, 3);
                return;
            }
            now += 100;
        }
        panic!("expected max_defer restart");
    }

    #[test]
    fn scheduler_child_exited_picks_cursor_gap_start_at_cursor() {
        use super::scheduler::{next_action, Action, ChildRun, Event, ExitKind, State};
        let mut st = State::new(10);
        st.child = Some(ChildRun { start_slot: 0, end_slot: 10 });
        st.cursor_slot = Some(7);
        st.cursor_changed_at = Some(100);
        st.pending_since = Some(100);
        let a = next_action(&mut st, &test_cfg(), Event::ChildExited { made_progress: true, kind: ExitKind::Natural }, 200);
        assert_eq!(a, Action::Restart { slot: 7 });
    }

    #[test]
    fn scheduler_child_exited_picks_next_gap_after_decode_pos() {
        use super::scheduler::{next_action, Action, ChildRun, Event, ExitKind, State};
        let mut st = State::new(10);
        st.child = Some(ChildRun { start_slot: 0, end_slot: 5 });
        st.decode_pos = Some(4.0);
        st.filled[0] = true; st.filled[1] = true; st.filled[2] = true; st.filled[3] = true; st.filled[4] = true;
        let a = next_action(&mut st, &test_cfg(), Event::ChildExited { made_progress: true, kind: ExitKind::Natural }, 0);
        assert_eq!(a, Action::SpawnGap { start_slot: 5, end_slot: 10 });
    }

    #[test]
    fn scheduler_child_exited_wraps_to_earliest_gap() {
        use super::scheduler::{next_action, Action, ChildRun, Event, ExitKind, State};
        let mut st = State::new(10);
        st.child = Some(ChildRun { start_slot: 5, end_slot: 10 });
        st.decode_pos = Some(9.0);
        st.filled[5] = true; st.filled[6] = true; st.filled[7] = true; st.filled[8] = true; st.filled[9] = true;
        let a = next_action(&mut st, &test_cfg(), Event::ChildExited { made_progress: true, kind: ExitKind::Natural }, 0);
        assert_eq!(a, Action::SpawnGap { start_slot: 0, end_slot: 5 });
    }

    #[test]
    fn scheduler_eof_fills_tail_beyond_last_pts() {
        use super::scheduler::{next_action, Action, Event, State};
        let mut cfg = test_cfg();
        cfg.slot_count = 5;
        let mut st = State::new(5);
        st.filled[0] = true; st.filled[1] = true; st.filled[2] = true;
        let a = next_action(&mut st, &cfg, Event::EndOfFile { last_decoded_pts: Some(2.0) }, 0);
        assert_eq!(a, Action::Done);
        assert!(st.filled[3]);
        assert!(st.filled[4]);
    }

    #[test]
    fn scheduler_repeated_no_progress_marks_unfillable_then_done() {
        use super::scheduler::{next_action, Action, ChildRun, Event, ExitKind, State};
        let mut cfg = test_cfg();
        cfg.slot_count = 3;
        cfg.max_failures = 3;
        let mut st = State::new(3);
        for i in 0..3 {
            st.child = Some(ChildRun { start_slot: 0, end_slot: 3 });
            let _ = next_action(&mut st, &cfg, Event::ChildExited { made_progress: false, kind: ExitKind::Crashed }, i);
        }
        assert!(st.unfillable[0], "frontier slot should be unfillable after N failures");
        for i in 0..3 {
            st.child = Some(ChildRun { start_slot: 1, end_slot: 3 });
            let _ = next_action(&mut st, &cfg, Event::ChildExited { made_progress: false, kind: ExitKind::Natural }, 10 + i);
        }
        assert!(st.unfillable[1]);
        for i in 0..3 {
            st.child = Some(ChildRun { start_slot: 2, end_slot: 3 });
            let a = next_action(&mut st, &cfg, Event::ChildExited { made_progress: false, kind: ExitKind::Crashed }, 20 + i);
            if i == 2 {
                assert_eq!(a, Action::Done);
            }
        }
        assert!(st.unfillable[2]);
        assert!(st.is_done());
    }

    #[test]
    fn scheduler_no_infinite_spawn_on_no_progress() {
        use super::scheduler::{next_action, Action, ChildRun, Event, ExitKind, State};
        let mut cfg = test_cfg();
        cfg.slot_count = 1;
        cfg.max_failures = 2;
        let mut st = State::new(1);
        st.child = Some(ChildRun { start_slot: 0, end_slot: 1 });
        let a1 = next_action(&mut st, &cfg, Event::ChildExited { made_progress: false, kind: ExitKind::Crashed }, 0);
        assert!(matches!(a1, Action::SpawnGap { .. } | Action::Restart { .. }));
        st.child = Some(ChildRun { start_slot: 0, end_slot: 1 });
        let a2 = next_action(&mut st, &cfg, Event::ChildExited { made_progress: false, kind: ExitKind::Crashed }, 1);
        assert_eq!(a2, Action::Done);
        assert!(st.unfillable[0]);
    }

    #[test]
    fn scheduler_killed_does_not_count_as_failure() {
        use super::scheduler::{next_action, Action, ChildRun, Event, ExitKind, State};
        let mut cfg = test_cfg();
        cfg.slot_count = 2;
        cfg.max_failures = 1;
        let mut st = State::new(2);
        for _ in 0..5 {
            st.child = Some(ChildRun { start_slot: 0, end_slot: 2 });
            let a = next_action(&mut st, &cfg, Event::ChildExited { made_progress: false, kind: ExitKind::Killed }, 0);
            assert!(!st.unfillable[0]);
            assert!(matches!(a, Action::SpawnGap { .. } | Action::Restart { .. } | Action::WaitUntil(_) | Action::Done));
        }
    }

    #[test]
    fn scheduler_bitset_full_means_done() {
        use super::scheduler::{next_action, Action, Event, State};
        let mut st = State::new(3);
        st.filled = vec![true, true, true];
        let a = next_action(&mut st, &test_cfg(), Event::Tick, 0);
        assert_eq!(a, Action::Done);
    }

    #[test]
    fn scheduler_cursor_after_done_is_noop() {
        use super::scheduler::{next_action, Action, Event, State};
        let mut st = State::new(3);
        st.filled = vec![true, true, true];
        let a = next_action(&mut st, &test_cfg(), Event::CursorChanged { slot: 1 }, 100);
        assert_eq!(a, Action::Continue);
    }

    #[test]
    fn scheduler_frame_decoded_fills_and_done_when_complete() {
        use super::scheduler::{next_action, Action, Event, State};
        let mut cfg = test_cfg();
        cfg.slot_count = 2;
        cfg.fps = 1;
        let mut st = State::new(2);
        st.filled[0] = true;
        let a = next_action(&mut st, &cfg, Event::FrameDecoded { pts: 1.0 }, 0);
        assert_eq!(a, Action::Done);
        assert!(st.filled[1]);
        assert_eq!(st.decode_pos, Some(1.0));
    }

    #[test]
    fn scheduler_condvar_thread_cursor_wakes_cancel_wakes_done_exits() {
        // Phase 2a: test-only scheduler loop proving condvar/thread contract.
        // No production runtime wiring changed.
        use super::scheduler::{next_action, Action, Config, Event, State};
        use std::sync::{Arc, Condvar, Mutex};
        use std::time::Duration;

        #[derive(Default)]
        struct Mailbox {
            state: Mutex<MailState>,
            wake: Condvar,
        }
        #[derive(Default)]
        struct MailState {
            cursor: Option<usize>,
            cancelled: bool,
            // when true, simulate that all frames are already filled (Done path)
            force_done: bool,
        }
        impl Mailbox {
            fn set_cursor(&self, slot: usize) { let mut s = self.state.lock().unwrap(); s.cursor = Some(slot); self.wake.notify_all(); }
            fn cancel(&self) { let mut s = self.state.lock().unwrap(); s.cancelled = true; self.wake.notify_all(); }
            fn force_done(&self) { let mut s = self.state.lock().unwrap(); s.force_done = true; self.wake.notify_all(); }
        }

        let cfg = Config { slot_count: 10, fps: 1, t_dwell_ms: 10, max_defer_ms: 100, breakeven_s: 1.0, max_failures: 3 };
        let mailbox = Arc::new(Mailbox::default());
        let mb = mailbox.clone();
        let handle = std::thread::spawn(move || {
            let mut st = State::new(cfg.slot_count);
            let mut cursor_seen = false;
            loop {
                let event = {
                    let mut s = mb.state.lock().unwrap();
                    loop {
                        if s.cancelled { break Event::Cancel; }
                        if s.force_done {
                            // mark all filled so Tick -> Done
                            st.filled.fill(true);
                            break Event::Tick;
                        }
                        if let Some(slot) = s.cursor.take() {
                            cursor_seen = true;
                            break Event::CursorChanged { slot };
                        }
                        s = mb.wake.wait_timeout(s, Duration::from_millis(50)).unwrap().0;
                        // timeout -> Tick
                        if !cursor_seen {
                            // keep waiting
                            continue;
                        } else {
                            break Event::Tick;
                        }
                    }
                };
                let action = next_action(&mut st, &cfg, event, 0);
                match action {
                    Action::Cancel | Action::Done => return action,
                    Action::Continue | Action::WaitUntil(_) | Action::Restart { .. } | Action::SpawnGap { .. } => {}
                }
            }
        });

        // cursor wakes
        mailbox.set_cursor(5);
        std::thread::sleep(Duration::from_millis(30));
        // Done path exits cleanly
        mailbox.force_done();
        let result = handle.join().expect("thread exits cleanly");
        assert_eq!(result, Action::Done);

        // cancel wakes/exits cleanly (separate thread)
        let mailbox2 = Arc::new(Mailbox::default());
        let mb2 = mailbox2.clone();
        let cfg2 = Config { slot_count: 10, fps: 1, t_dwell_ms: 10, max_defer_ms: 100, breakeven_s: 1.0, max_failures: 3 };
        let handle2 = std::thread::spawn(move || {
            let mut st = State::new(cfg2.slot_count);
            loop {
                let event = {
                    let mut s = mb2.state.lock().unwrap();
                    while !s.cancelled && s.cursor.is_none() {
                        s = mb2.wake.wait_timeout(s, Duration::from_millis(500)).unwrap().0;
                    }
                    if s.cancelled { Event::Cancel } else { Event::CursorChanged { slot: s.cursor.take().unwrap() } }
                };
                let action = next_action(&mut st, &cfg2, event, 0);
                if matches!(action, Action::Cancel | Action::Done) { return action; }
            }
        });
        std::thread::sleep(Duration::from_millis(30));
        mailbox2.cancel();
        let result2 = handle2.join().expect("thread exits cleanly on cancel");
        assert_eq!(result2, Action::Cancel);
    }

    /// Phase 2.0 baseline harness. The numbers in
    /// `storyboard-phase20-baseline.md` were recorded at tag
    /// `pre-scheduler-baseline`; the harness itself drives whatever `Generator`
    /// is compiled in, so it still works for cursor-latency A/B runs.
    ///
    /// Measurement point "cursor -> frame" = from `Generator::demand(t)` call
    /// to the matching-slot `GeneratedFrame` received on the channel (texture/UI
    /// upload is NOT counted). All runs happen in one process/session.
    ///
    /// Env:
    /// - PV_THUMB_PROBE=<media file> (required)
    /// - PV_THUMB_DURATION_MS=<ms> (optional; if missing, probed via ffprobe)
    /// - PV_THUMB_RUNS=<n> (optional, default 5)
    #[test]
    #[ignore = "manual probe: Phase 2.0 baseline harness (needs PV_THUMB_PROBE)"]
    fn probe_phase20_baseline_harness() {
        use std::collections::HashSet;
        use std::time::{Duration, Instant};

        let path = std::env::var("PV_THUMB_PROBE").expect("set PV_THUMB_PROBE");
        let runs: usize = std::env::var("PV_THUMB_RUNS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(5);
        let duration_ms: u64 = std::env::var("PV_THUMB_DURATION_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(|| probe_duration_ms(&path).expect("duration"));
        let source_fps = probe_source_fps(&path);
        let layout = Layout::for_media(duration_ms, source_fps);
        eprintln!("=== Phase 2.0 baseline harness ===");
        eprintln!("media={path}");
        eprintln!("duration_ms={duration_ms} source_fps={source_fps:?} layout_fps={} slots={}", layout.fps, layout.slot_count);
        eprintln!("runs={runs} (same process/session)");
        eprintln!("measurement_point=cursor->frame = demand() call -> matching GeneratedFrame on channel (no texture/UI)");

        // --- Coverage time (no cursor): spawn to all slots observed.
        let mut coverage_ms: Vec<u128> = Vec::new();
        for run in 0..runs {
            let (tx, rx) = std::sync::mpsc::channel();
            let mut generator = Generator::spawn(
                GenerateRequest { generation: Generation(run as u64 + 1), path: path.clone(), layout },
                tx,
            );
            let start = Instant::now();
            let mut seen: HashSet<usize> = HashSet::new();
            let deadline = Instant::now() + Duration::from_secs(120);
            while seen.len() < layout.slot_count && Instant::now() < deadline {
                match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok(frame) => { seen.insert(frame.slot); }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            let elapsed = start.elapsed().as_millis();
            coverage_ms.push(elapsed);
            eprintln!("coverage run {run}: {elapsed} ms, slots={}/{}", seen.len(), layout.slot_count);
            generator.cancel();
        }
        report_stats("coverage_ms(no_cursor)", &coverage_ms);

        // --- Cursor scenario (§7) demand latency.
        // Two speeds: slow ~100ms/slot, fast ~10ms/slot. Pause 300ms every 5s worth of slots.
        // For each visited slot we call demand(slot_time) and wait for that slot frame.
        // We run the scenario against a fresh generator per run (same process).
        let slot_count = layout.slot_count;
        let slot_time = |slot: usize| -> f64 { (slot as f64) / (layout.fps as f64) };
        let scan_step: usize = std::env::var("PV_THUMB_STEP").ok().and_then(|v| v.parse().ok()).unwrap_or(5);
        eprintln!("scan_step={scan_step} (visit every Nth slot; plan states scan to end - sampled to keep runtime bounded, documented)");
        for &(label, step_ms) in &[("slow_100ms_per_slot", 100u64), ("fast_10ms_per_slot", 10u64)] {
            let mut run_latencies_ms: Vec<Vec<u128>> = Vec::new();
            let mut restart_counts: Vec<usize> = Vec::new(); // demand calls issued (proxy; a pre-scheduler arch had no restart concept)
            for run in 0..runs {
                let (tx, rx) = std::sync::mpsc::channel();
                let mut generator = Generator::spawn(
                    GenerateRequest { generation: Generation(100 + run as u64), path: path.clone(), layout },
                    tx,
                );
                // Drain nothing initially; we will demand as we go.
                let mut seen: HashSet<usize> = HashSet::new();
                let mut latencies: Vec<u128> = Vec::new();
                let mut demands: usize = 0;
                let start = Instant::now();
                let mut slot: usize = 0;
                let mut last_pause_slot: usize = 0;
                // 5 seconds worth of slots
                let pause_every_slots = (5.0 * layout.fps as f64).round() as usize;
                while slot < slot_count {
                    let t = slot_time(slot);
                    let t0 = Instant::now();
                    generator.demand(t);
                    demands += 1;
                    // wait for matching slot frame (or timeout)
                    let mut got = false;
                    let deadline = Instant::now() + Duration::from_secs(10);
                    while Instant::now() < deadline {
                        match rx.recv_timeout(Duration::from_millis(200)) {
                            Ok(frame) => {
                                seen.insert(frame.slot);
                                if frame.slot == slot {
                                    latencies.push(t0.elapsed().as_millis());
                                    got = true;
                                    break;
                                }
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                    if !got {
                        // record timeout as sentinel (u128::MAX) but keep going
                        latencies.push(u128::MAX);
                        eprintln!("{label} run {run}: timeout waiting slot {slot} t={t:.3}s");
                    }
                    // pause 300ms every ~5s of content
                    if pause_every_slots > 0 && slot - last_pause_slot >= pause_every_slots {
                        std::thread::sleep(Duration::from_millis(300));
                        last_pause_slot = slot;
                    }
                    // advance by scan_step slots (sampled; speed controls pacing)
                    std::thread::sleep(Duration::from_millis(step_ms));
                    slot += scan_step;
                    // Also drain any extra frames to avoid unbounded channel growth
                    while let Ok(frame) = rx.try_recv() { seen.insert(frame.slot); }
                }
                let total = start.elapsed().as_millis();
                eprintln!("{label} run {run}: total={total} ms demands={demands} seen={}/{} latencies_recorded={}", seen.len(), slot_count, latencies.len());
                run_latencies_ms.push(latencies);
                restart_counts.push(demands);
                generator.cancel();
            }
            // Aggregate per-run medians/max (excluding timeouts)
            let mut medians: Vec<u128> = Vec::new();
            let mut maxes: Vec<u128> = Vec::new();
            for (i, lats) in run_latencies_ms.iter().enumerate() {
                let mut ok: Vec<u128> = lats.iter().copied().filter(|v| *v != u128::MAX).collect();
                ok.sort();
                let median = percentile(&ok, 50);
                let max = ok.last().copied().unwrap_or(0);
                let timeouts = lats.iter().filter(|v| **v == u128::MAX).count();
                eprintln!("{label} run {i}: latency median={median} ms max={max} ms timeouts={timeouts} demands={}", restart_counts[i]);
                medians.push(median);
                maxes.push(max);
            }
            report_stats(&format!("{label} latency_median_ms_per_run"), &medians);
            report_stats(&format!("{label} latency_max_ms_per_run"), &maxes);
            eprintln!("{label} demands_per_run={restart_counts:?} (1 demand per visited slot)");
        }

        // --- Restart/keyframe-distance latency (>=5 positions, different preceding keyframe distances).
        // GOP assumed 250 frames at 30fps = 8.333s (verified for SSOT file; record actual).
        // We measure each position with a FRESH generator so fine-pass position doesn't hide demand latency.
        let positions: Vec<(f64, &str)> = vec![
            (8.5,  "0.167s after KF@8.333"),
            (10.0, "1.667s after KF@8.333"),
            (20.0, "3.333s after KF@16.667"),
            (30.0, "5.000s after KF@25.000"),
            (40.0, "6.667s after KF@33.333"),
            (50.5, "0.500s after KF@50.000"),
        ];
        eprintln!("restart/keyframe-distance probe: {} positions, {} runs each, fresh generator per measurement", positions.len(), runs);
        eprintln!("note: GOP/keyframe distances are for SSOT 30fps g=250 file; verify with ffprobe");
        for (pos, label) in &positions {
            let mut lats: Vec<u128> = Vec::new();
            let target_slot = ((*pos) * layout.fps as f64 + 1e-6).floor() as usize;
            for run in 0..runs {
                let (tx, rx) = std::sync::mpsc::channel();
                let mut generator = Generator::spawn(
                    GenerateRequest { generation: Generation(200 + run as u64), path: path.clone(), layout },
                    tx,
                );
                // small settle to let generator thread start (not counted)
                std::thread::sleep(Duration::from_millis(50));
                let t0 = Instant::now();
                generator.demand(*pos);
                let mut got = false;
                let deadline = Instant::now() + Duration::from_secs(10);
                while Instant::now() < deadline {
                    match rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(frame) => {
                            if frame.slot == target_slot {
                                lats.push(t0.elapsed().as_millis());
                                got = true;
                                break;
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                if !got { lats.push(u128::MAX); eprintln!("  pos {pos}s ({label}) run {run}: TIMEOUT slot={target_slot}"); }
                else { eprintln!("  pos {pos}s ({label}) run {run}: {} ms (slot {target_slot})", lats.last().unwrap()); }
                generator.cancel();
            }
            let mut ok: Vec<u128> = lats.iter().copied().filter(|v| *v != u128::MAX).collect();
            ok.sort();
            eprintln!("  pos {pos}s ({label}): median={} ms max={} ms n_ok={}/{}", percentile(&ok,50), ok.last().copied().unwrap_or(0), ok.len(), lats.len());
        }
    }

    /// Phase 2b / C2: a commit demand must restart at the requested slot and
    /// the first frame emitted at/after that slot must be the slot itself.
    #[test]
    #[ignore = "manual probe: Phase 2b C2 (needs PV_THUMB_PROBE=<media>)"]
    fn probe_phase2b_restart_slot_matches() {
        use std::time::{Duration, Instant};

        let path = std::env::var("PV_THUMB_PROBE").expect("set PV_THUMB_PROBE");
        let duration_ms = std::env::var("PV_THUMB_DURATION_MS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| probe_duration_ms(&path).expect("duration"));
        let layout = Layout::for_media(duration_ms, probe_source_fps(&path));
        let target_s = std::env::var("PV_THUMB_TARGET")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(20.0);
        let target_slot = layout.slot_for_time(target_s);
        super::reset_child_counters();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut generator = Generator::spawn(
            GenerateRequest {
                generation: Generation(1),
                path,
                layout,
            },
            tx,
        );
        // Let the startup child produce its first frame, then clear the pipe.
        let first = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("startup frame");
        eprintln!(
            "startup slot={} (layout fps={} slots={})",
            first.slot, layout.fps, layout.slot_count
        );
        while rx.try_recv().is_ok() {}
        generator.demand_commit(target_s);
        let started = Instant::now();
        let mut first_at_or_after: Option<usize> = None;
        while started.elapsed() < Duration::from_secs(20) {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(frame) => {
                    if frame.slot >= target_slot {
                        first_at_or_after = Some(frame.slot);
                        eprintln!(
                            "commit target_s={target_s} target_slot={target_slot} first_slot={} latency_ms={}",
                            frame.slot,
                            started.elapsed().as_millis()
                        );
                        break;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        assert_eq!(
            first_at_or_after,
            Some(target_slot),
            "first frame after restart must carry the requested slot (C2)"
        );
        assert!(
            super::max_live_children() <= 1,
            "I1: at most one ffmpeg child may be alive"
        );
        generator.cancel();
    }

    /// Phase 2b / I5: a file shorter than the declared layout must reach EOF,
    /// fill the tail with the last decoded image and stop (no infinite respawn).
    #[test]
    #[ignore = "manual probe: Phase 2b truncated file (needs PV_THUMB_PROBE=<media>)"]
    fn probe_phase2b_truncated_file_terminates() {
        use std::time::{Duration, Instant};

        let source = std::env::var("PV_THUMB_PROBE").expect("set PV_THUMB_PROBE");
        let short = std::env::temp_dir().join("vidcraft-ssot-truncated-2s.mp4");
        let status = Command::new("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-i",
                &source,
                "-t",
                "2",
                "-c",
                "copy",
                short.to_str().expect("path"),
            ])
            .stdin(Stdio::null())
            .status()
            .expect("ffmpeg to cut a short clip");
        assert!(status.success(), "ffmpeg must cut the truncated fixture");
        // Declared 10 s while the file holds ~2 s: the scheduler must handle
        // early EOF instead of respawning the same gap forever.
        let layout = Layout::for_media(10_000, probe_source_fps(&short.to_string_lossy()));
        super::reset_child_counters();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut generator = Generator::spawn(
            GenerateRequest {
                generation: Generation(1),
                path: short.to_string_lossy().into_owned(),
                layout,
            },
            tx,
        );
        let mut seen = std::collections::HashSet::new();
        let mut disconnected = false;
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(30) {
            match rx.recv_timeout(Duration::from_millis(300)) {
                Ok(frame) => {
                    assert!(frame.slot < layout.slot_count);
                    seen.insert(frame.slot);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        eprintln!(
            "truncated: max_failures={} seen={}/{} slots elapsed_ms={} disconnected={disconnected}",
            super::runtime_config(layout).max_failures,
            seen.len(),
            layout.slot_count,
            started.elapsed().as_millis()
        );
        assert!(disconnected, "generator must terminate, not respawn forever");
        assert!(!seen.is_empty(), "the valid part of the file must be decoded");
        assert!(
            super::max_live_children() <= 1,
            "I1: at most one ffmpeg child may be alive"
        );
        generator.cancel();
    }

    /// Phase 3a: one harness, env-selected sections. Run with
    /// `--test-threads=1` because the scheduler trace is process-global.
    ///
    /// Env: PV_THUMB_PROBE, PV_THUMB_RUNS (>=5), PV_THUMB_STEP (sampled scan),
    /// PV_THUMB_T_DWELL / PV_THUMB_MAX_DEFER / PV_THUMB_BREAKEVEN /
    /// PV_THUMB_MAX_FAILURES (parameter sweep), PV_THUMB_SKIP_COVERAGE=1,
    /// PV_THUMB_SKIP_RESTART=1, PV_THUMB_SKIP_HOVER=1,
    /// PV_THUMB_SKIP_CONTINUOUS=1, PV_THUMB_SKIP_CURSOR=1.
    #[test]
    #[ignore = "manual probe: Phase 3a parameter sweep (needs PV_THUMB_PROBE)"]
    fn probe_phase3a_parameter_sweep() {
        use std::collections::HashSet;
        use std::time::{Duration, Instant};

        let path = std::env::var("PV_THUMB_PROBE").expect("set PV_THUMB_PROBE");
        let runs: usize = std::env::var("PV_THUMB_RUNS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(5);
        let scan_step: usize = std::env::var("PV_THUMB_STEP")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(30);
        let duration_ms = std::env::var("PV_THUMB_DURATION_MS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or_else(|| probe_duration_ms(&path).expect("duration"));
        let layout = Layout::for_media(duration_ms, probe_source_fps(&path));
        let skip_coverage = std::env::var("PV_THUMB_SKIP_COVERAGE").as_deref() == Ok("1");
        let skip_restart = std::env::var("PV_THUMB_SKIP_RESTART").as_deref() == Ok("1");
        let skip_hover = std::env::var("PV_THUMB_SKIP_HOVER").as_deref() == Ok("1");
        let skip_continuous = std::env::var("PV_THUMB_SKIP_CONTINUOUS").as_deref() == Ok("1");
        let skip_cursor = std::env::var("PV_THUMB_SKIP_CURSOR").as_deref() == Ok("1");
        let dwell = std::env::var("PV_THUMB_T_DWELL")
            .unwrap_or_else(|_| super::DEFAULT_T_DWELL_MS.to_string());
        let max_defer = std::env::var("PV_THUMB_MAX_DEFER")
            .unwrap_or_else(|_| super::DEFAULT_MAX_DEFER_MS.to_string());
        let breakeven = std::env::var("PV_THUMB_BREAKEVEN")
            .unwrap_or_else(|_| super::DEFAULT_BREAKEVEN_S.to_string());
        let max_failures = std::env::var("PV_THUMB_MAX_FAILURES")
            .unwrap_or_else(|_| super::DEFAULT_MAX_FAILURES.to_string());
        eprintln!(
            "=== Phase 3a sweep: dwell={dwell} max_defer={max_defer} breakeven={breakeven} max_failures={max_failures} runs={runs} step={scan_step} ==="
        );
        eprintln!(
            "media={path} duration_ms={duration_ms} fps={} slots={}",
            layout.fps, layout.slot_count
        );

        let mut coverage_ms: Vec<u128> = Vec::new();
        let mut pooled_restart_ms: Vec<u128> = Vec::new();

        // --- Pass thuần: coverage with no cursor events at all (v8.1 definition).
        if !skip_coverage {
            let mut spawn_counts: Vec<usize> = Vec::new();
            for run in 0..runs {
                super::reset_child_counters();
                let _ = super::take_sched_events();
                let (tx, rx) = std::sync::mpsc::channel();
                let mut generator = Generator::spawn(
                    GenerateRequest {
                        generation: Generation(run as u64 + 1),
                        path: path.clone(),
                        layout,
                    },
                    tx,
                );
                let start = Instant::now();
                let mut seen: HashSet<usize> = HashSet::new();
                let deadline = start + Duration::from_secs(180);
                let mut disconnected = false;
                while Instant::now() < deadline {
                    match rx.recv_timeout(Duration::from_millis(300)) {
                        Ok(frame) => {
                            seen.insert(frame.slot);
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            disconnected = true;
                            break;
                        }
                    }
                }
                let elapsed = start.elapsed().as_millis();
                let events = super::take_sched_events();
                let spawns = events.iter().filter(|event| event.kind == "spawn").count();
                coverage_ms.push(elapsed);
                spawn_counts.push(spawns);
                eprintln!(
                    "pass_thuần run {run}: {elapsed} ms slots={}/{} spawns={spawns} disconnected={disconnected} peak_children={}",
                    seen.len(),
                    layout.slot_count,
                    super::max_live_children()
                );
                generator.cancel();
            }
            report_stats("pass_thuần_coverage_ms", &coverage_ms);
            eprintln!("pass_thuần_spawns_per_run={spawn_counts:?}");
        }

        // --- Restart latency at >=5 positions with different keyframe distances.
        // Each measurement uses a fresh generator. The commit is sent before
        // the startup child can fill the target; latency_restart comes from
        // the scheduler trace (Restart -> first frame emitted), cursor latency
        // is demand_commit -> that frame.
        if !skip_restart {
            let positions: Vec<(f64, &str)> = vec![
                (8.5, "0.167s after KF@8.333"),
                (10.0, "1.667s after KF@8.333"),
                (20.0, "3.333s after KF@16.667"),
                (30.0, "5.000s after KF@25.000"),
                (40.0, "6.667s after KF@33.333"),
                (50.5, "0.500s after KF@50.000"),
            ];
            for (pos, label) in &positions {
                let target_slot = layout.slot_for_time(*pos);
                let mut cursor_ms: Vec<u128> = Vec::new();
                let mut restart_ms: Vec<u128> = Vec::new();
                for run in 0..runs {
                    let _ = super::take_sched_events();
                    let (tx, rx) = std::sync::mpsc::channel();
                    let mut generator = Generator::spawn(
                        GenerateRequest {
                            generation: Generation(100 + run as u64),
                            path: path.clone(),
                            layout,
                        },
                        tx,
                    );
                    // No settle sleep: a far commit must arrive before the
                    // startup gap has filled the target slot.
                    while rx.try_recv().is_ok() {}
                    let started = Instant::now();
                    generator.demand_commit(*pos);
                    let mut run_cursor: Option<u128> = None;
                    let deadline = started + Duration::from_secs(15);
                    while Instant::now() < deadline {
                        match rx.recv_timeout(Duration::from_millis(100)) {
                            Ok(frame) if frame.slot == target_slot => {
                                run_cursor = Some(started.elapsed().as_millis());
                                break;
                            }
                            Ok(_) => {}
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                    let events = super::take_sched_events();
                    let restart = events
                        .iter()
                        .find(|event| event.kind == "restart_latency" && event.slot == target_slot)
                        .and_then(|event| event.value_ms);
                    if let Some(latency) = restart {
                        restart_ms.push(latency as u128);
                        if let Some(cursor) = run_cursor {
                            cursor_ms.push(cursor);
                        }
                    }
                    eprintln!(
                        "restart pos={pos}s ({label}) slot={target_slot} run={run}: cursor={} ms restart={} ms got={} restarts={}",
                        run_cursor.map(|value| value.to_string()).unwrap_or_else(|| "none".into()),
                        restart.map(|value| value.to_string()).unwrap_or_else(|| "none".into()),
                        run_cursor.is_some(),
                        events.iter().filter(|event| event.kind == "restart").count()
                    );
                    generator.cancel();
                }
                report_stats(&format!("restart_pos_{pos}_cursor_ms"), &cursor_ms);
                report_stats(&format!("restart_pos_{pos}_latency_ms"), &restart_ms);
                pooled_restart_ms.extend(restart_ms);
            }
            report_stats("restart_latency_pooled_ms", &pooled_restart_ms);
        }

        // --- Hover debounce: same far jumps via `demand` (not commit). This is
        // the section used to choose T_dwell from restart count + latency.
        if !skip_hover {
            let positions: Vec<(f64, &str)> = vec![
                (8.5, "0.167s after KF@8.333"),
                (20.0, "3.333s after KF@16.667"),
                (40.0, "6.667s after KF@33.333"),
            ];
            for (pos, label) in &positions {
                let target_slot = layout.slot_for_time(*pos);
                let mut cursor_ms: Vec<u128> = Vec::new();
                let mut restart_ms: Vec<u128> = Vec::new();
                let mut restart_counts: Vec<usize> = Vec::new();
                for run in 0..runs {
                    let _ = super::take_sched_events();
                    let (tx, rx) = std::sync::mpsc::channel();
                    let mut generator = Generator::spawn(
                        GenerateRequest {
                            generation: Generation(300 + run as u64),
                            path: path.clone(),
                            layout,
                        },
                        tx,
                    );
                    while rx.try_recv().is_ok() {}
                    let started = Instant::now();
                    generator.demand(*pos);
                    let mut run_cursor: Option<u128> = None;
                    let deadline = started + Duration::from_secs(15);
                    while Instant::now() < deadline {
                        match rx.recv_timeout(Duration::from_millis(100)) {
                            Ok(frame) if frame.slot == target_slot => {
                                run_cursor = Some(started.elapsed().as_millis());
                                break;
                            }
                            Ok(_) => {}
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                    let events = super::take_sched_events();
                    let restarts = events.iter().filter(|event| event.kind == "restart").count();
                    let latency = events
                        .iter()
                        .find(|event| event.kind == "restart_latency" && event.slot == target_slot)
                        .and_then(|event| event.value_ms);
                    restart_counts.push(restarts);
                    if let Some(value) = latency {
                        restart_ms.push(value as u128);
                    }
                    if let (Some(cursor), Some(_)) = (run_cursor, latency) {
                        cursor_ms.push(cursor);
                    }
                    eprintln!(
                        "hover pos={pos}s ({label}) slot={target_slot} run={run}: cursor={} ms restart={} ms restarts={restarts}",
                        run_cursor.map(|value| value.to_string()).unwrap_or_else(|| "none".into()),
                        latency.map(|value| value.to_string()).unwrap_or_else(|| "none".into())
                    );
                    generator.cancel();
                }
                eprintln!("hover_pos_{pos}_restarts_per_run={restart_counts:?}");
                report_stats(&format!("hover_pos_{pos}_cursor_ms"), &cursor_ms);
                report_stats(&format!("hover_pos_{pos}_latency_ms"), &restart_ms);
            }
        }

        // --- Continuous hover: events closer than T_dwell keep resetting the
        // debounce; max_defer is the only bound. Used to choose max_defer.
        if !skip_continuous {
            let targets: Vec<f64> = vec![10.0, 20.0, 30.0, 40.0, 50.0];
            let final_slot = layout.slot_for_time(*targets.last().expect("targets"));
            let mut total_ms: Vec<u128> = Vec::new();
            let mut restarts: Vec<usize> = Vec::new();
            for run in 0..runs {
                let _ = super::take_sched_events();
                let (tx, rx) = std::sync::mpsc::channel();
                let mut generator = Generator::spawn(
                    GenerateRequest {
                        generation: Generation(400 + run as u64),
                        path: path.clone(),
                        layout,
                    },
                    tx,
                );
                while rx.try_recv().is_ok() {}
                let started = Instant::now();
                for target in &targets {
                    generator.demand(*target);
                    std::thread::sleep(Duration::from_millis(40));
                }
                let deadline = started + Duration::from_secs(15);
                while Instant::now() < deadline {
                    match rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(frame) if frame.slot == final_slot => break,
                        Ok(_) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                total_ms.push(started.elapsed().as_millis());
                let events = super::take_sched_events();
                let count = events.iter().filter(|event| event.kind == "restart").count();
                restarts.push(count);
                eprintln!(
                    "continuous_hover run={run}: total={} ms restarts={count} final_slot={final_slot}",
                    total_ms.last().unwrap()
                );
                generator.cancel();
            }
            report_stats("continuous_hover_total_ms", &total_ms);
            eprintln!("continuous_hover_restarts_per_run={restarts:?}");
        }

        if !skip_cursor {
            // --- Cursor scenario §7 (sampled step, two speeds, >=5 runs each).
            // New runtime has first-write-wins: a slot already emitted is a cache
            // hit (0 ms), it is not re-decoded. We keep every frame on the channel
            // instead of draining slots that a later demand still needs.
            let slot_time = |slot: usize| slot as f64 / layout.fps as f64;
            let pause_every_slots = (5.0 * layout.fps as f64).round() as usize;
            for (label, step_ms) in &[("slow_100ms_per_slot", 100u64), ("fast_10ms_per_slot", 10u64)] {
                let mut totals: Vec<u128> = Vec::new();
                let mut medians: Vec<u128> = Vec::new();
                let mut miss_medians: Vec<u128> = Vec::new();
                let mut maxes: Vec<u128> = Vec::new();
                let mut cache_hits: Vec<usize> = Vec::new();
                let mut restart_counts: Vec<usize> = Vec::new();
                let mut restart_latencies: Vec<Vec<u128>> = Vec::new();
                for run in 0..runs {
                    super::reset_child_counters();
                    let _ = super::take_sched_events();
                    let (tx, rx) = std::sync::mpsc::channel();
                    let mut generator = Generator::spawn(
                        GenerateRequest {
                            generation: Generation(200 + run as u64),
                            path: path.clone(),
                            layout,
                        },
                        tx,
                    );
                    let started = Instant::now();
                    let mut arrived_at: std::collections::HashMap<usize, Instant> = std::collections::HashMap::new();
                    let mut latencies: Vec<u128> = Vec::new();
                    let mut miss_latencies: Vec<u128> = Vec::new();
                    let mut hits = 0usize;
                    let mut last_pause_slot = 0usize;
                    let mut slot = 0usize;
                    while slot < layout.slot_count {
                        while let Ok(frame) = rx.try_recv() {
                            arrived_at.entry(frame.slot).or_insert_with(Instant::now);
                        }
                        let t0 = Instant::now();
                        generator.demand(slot_time(slot));
                        let deadline = t0 + Duration::from_secs(10);
                        if let Some(arrived) = arrived_at.get(&slot) {
                            let _ = arrived;
                            latencies.push(0);
                            hits += 1;
                        } else {
                            let mut got = false;
                            while Instant::now() < deadline {
                                match rx.recv_timeout(Duration::from_millis(100)) {
                                    Ok(frame) => {
                                        let arrived = Instant::now();
                                        arrived_at.entry(frame.slot).or_insert(arrived);
                                        if frame.slot == slot {
                                            let latency = arrived.duration_since(t0).as_millis();
                                            latencies.push(latency);
                                            miss_latencies.push(latency);
                                            got = true;
                                            break;
                                        }
                                    }
                                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                                }
                            }
                            if !got {
                                latencies.push(u128::MAX);
                                miss_latencies.push(u128::MAX);
                                eprintln!("{label} run {run}: timeout at slot {slot}");
                            }
                        }
                        if pause_every_slots > 0 && slot.saturating_sub(last_pause_slot) >= pause_every_slots {
                            std::thread::sleep(Duration::from_millis(300));
                            last_pause_slot = slot;
                        }
                        std::thread::sleep(Duration::from_millis(*step_ms));
                        slot += scan_step;
                    }
                    totals.push(started.elapsed().as_millis());
                    cache_hits.push(hits);
                    let mut ok: Vec<u128> = latencies.iter().copied().filter(|value| *value != u128::MAX).collect();
                    ok.sort();
                    medians.push(percentile(&ok, 50));
                    maxes.push(ok.last().copied().unwrap_or(0));
                    let mut ok_miss: Vec<u128> = miss_latencies.iter().copied().filter(|value| *value != u128::MAX).collect();
                    ok_miss.sort();
                    miss_medians.push(percentile(&ok_miss, 50));
                    let events = super::take_sched_events();
                    let restarts = events.iter().filter(|event| event.kind == "restart").count();
                    restart_counts.push(restarts);
                    restart_latencies.push(
                        events
                            .iter()
                            .filter(|event| event.kind == "restart_latency")
                            .filter_map(|event| event.value_ms.map(u128::from))
                            .collect(),
                    );
                    eprintln!(
                        "{label} run {run}: total={} ms n={} cache_hits={} median={} ms miss_median={} ms max={} ms restarts={restarts} timeouts={} peak_children={}",
                        totals.last().unwrap(),
                        ok.len(),
                        hits,
                        medians.last().unwrap(),
                        miss_medians.last().unwrap(),
                        maxes.last().unwrap(),
                        latencies.len() - ok.len(),
                        super::max_live_children()
                    );
                    generator.cancel();
                }
                report_stats(&format!("{label}_total_ms"), &totals);
                report_stats(&format!("{label}_latency_median_per_run_ms"), &medians);
                report_stats(&format!("{label}_latency_miss_median_per_run_ms"), &miss_medians);
                report_stats(&format!("{label}_latency_max_per_run_ms"), &maxes);
                eprintln!("{label}_cache_hits_per_run={cache_hits:?}");
                eprintln!("{label}_restarts_per_run={restart_counts:?}");
                for (index, values) in restart_latencies.iter().enumerate() {
                    let mut sorted = values.clone();
                    sorted.sort();
                    eprintln!(
                        "{label} run {index}: restart_latency n={} median={} ms max={} ms",
                        sorted.len(),
                        percentile(&sorted, 50),
                        sorted.last().copied().unwrap_or(0)
                    );
                }
            }
        }

        if !coverage_ms.is_empty() && !pooled_restart_ms.is_empty() {
            let mut cov = coverage_ms.clone();
            cov.sort_unstable();
            let median_cov = median(&cov);
            let throughput =
                (duration_ms as f64 / 1000.0) / (median_cov as f64 / 1000.0);
            let mut lat = pooled_restart_ms.clone();
            lat.sort_unstable();
            let median_lat = median(&lat);
            let measured_breakeven = (median_lat as f64 / 1000.0) * throughput;
            eprintln!(
                "measured_throughput_video_s_per_wall_s={throughput:.4} slots_per_s={:.2}",
                layout.slot_count as f64 / (median_cov as f64 / 1000.0)
            );
            eprintln!(
                "measured_breakeven_s={measured_breakeven:.3} from restart_latency_median_ms={median_lat} and coverage_median_ms={median_cov}"
            );
        }
        }

    /// Phase 3a / C2: byte-identical frame at a slot reached by a mid-scan
    /// restart and by a direct restart, for one CFR and one VFR file.
    #[test]
    #[ignore = "manual probe: Phase 3a C2 CFR/VFR (needs PV_THUMB_PROBE)"]
    fn probe_phase3a_c2_cfr_vfr() {
        use std::time::Duration;

        let cfr = std::env::var("PV_THUMB_PROBE").expect("set PV_THUMB_PROBE");
        let vfr = std::env::var("PV_THUMB_VFR").unwrap_or_else(|_| {
            std::env::temp_dir().join("vidcraft-ssot-vfr-20s.mp4").to_string_lossy().into_owned()
        });
        for (label, path) in [("cfr", cfr.as_str()), ("vfr", vfr.as_str())] {
            let duration_ms = probe_duration_ms(path).expect("duration");
            let layout = Layout::for_media(duration_ms, probe_source_fps(path));
            let target_s = (duration_ms as f64 / 1000.0 * 0.6).min(12.0);
            let target_slot = layout.slot_for_time(target_s);
            // Return (slot, bytes) of the first frame at/after the target.
            // On VFR the fps filter rounds PTS to its grid, so the first slot
            // can be one slot later than the requested one; both paths must
            // nevertheless agree byte-for-byte.
            let capture = |mid_scan: bool| -> Option<(usize, Vec<u8>)> {
                let (tx, rx) = std::sync::mpsc::channel();
                let mut generator = Generator::spawn(
                    GenerateRequest {
                        generation: Generation(1),
                        path: path.to_string(),
                        layout,
                    },
                    tx,
                );
                if mid_scan {
                    // Let the startup child produce a few frames, so the
                    // commit really restarts from elsewhere.
                    let _ = rx.recv_timeout(Duration::from_secs(10));
                    while rx.try_recv().is_ok() {}
                }
                generator.demand_commit(target_s);
                let deadline = std::time::Instant::now() + Duration::from_secs(15);
                let mut found = None;
                while std::time::Instant::now() < deadline {
                    match rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(frame) if frame.slot >= target_slot => {
                            found = Some((frame.slot, frame.frame.data));
                            break;
                        }
                        Ok(_) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                generator.cancel();
                found
            };
            let a = capture(true);
            let b = capture(false);
            eprintln!(
                "C2 {label}: r_fps={:?} duration_ms={duration_ms} layout_fps={} requested_slot={target_slot} mid_scan_slot={:?} direct_slot={:?} bytes={:?}/{:?} bytes_equal={}",
                probe_source_fps(path),
                layout.fps,
                a.as_ref().map(|(slot, _)| *slot),
                b.as_ref().map(|(slot, _)| *slot),
                a.as_ref().map(|(_, data)| data.len()),
                b.as_ref().map(|(_, data)| data.len()),
                a.is_some() && a == b
            );
            assert!(a.is_some() && b.is_some(), "both restarts must produce a frame");
            assert_eq!(a, b, "PTS-mapped slot must carry the same image");
        }
    }

    /// Decode one slot range from a source and check the PTS pairing contract:
    /// strictly increasing slots, all in range, and an untruncated tail.
    fn check_dense_pairing(path: &str, duration_ms: u64, source_fps: f64) {
        if !std::path::Path::new(path).exists() {
            eprintln!("skipping: missing probe media {path}");
            return;
        }
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("skipping: ffmpeg missing");
            return;
        }
        let layout = Layout::for_media(duration_ms, Some(source_fps));
        let range = Range { start_slot: 100, end_slot: 100 + layout.fps as usize };
        let (tx, rx) = std::sync::mpsc::channel();
        let mut gen = spawn_dense_batch(DenseBatchRequest {
            generation: Generation(11),
            path: path.to_string(),
            layout,
            ranges: vec![range],
            keyframes_ms: Vec::new(),
            threads: 1,
        }, tx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut slots: Vec<usize> = Vec::new();
        let mut done = false;
        while std::time::Instant::now() < deadline {
            while let Ok(item) = rx.try_recv() {
                match item {
                    GeneratedItem::DenseFrame(f) => slots.push(f.slot),
                    GeneratedItem::DenseBatchDone { .. } => done = true,
                    _ => {}
                }
            }
            if done && gen.is_finished() { break; }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        gen.cancel();
        assert!(done, "{path}: batch should finish");
        assert!(slots.windows(2).all(|w| w[0] < w[1]), "{path}: slots must increase: {:?}", slots);
        assert!(slots.iter().all(|s| *s >= range.start_slot && *s < range.end_slot), "{path}: out of range: {:?}", slots);
        let expected = range.len_slots();
        let delta = slots.len().abs_diff(expected);
        // Source-fps rounding leaves a few boundary gaps; what must hold is a
        // consistent PTS mapping and an untruncated tail (I12).
        assert!(delta <= 4, "{path}: frame count {} vs expected {} (rounding allowed): {:?}", slots.len(), expected, slots);
        assert_eq!(slots.last().copied(), Some(range.end_slot - 1), "{path}: tail must not be truncated: {:?}", slots);
    }

    #[test]
    #[ignore] // real ffmpeg + prepared probe media
    fn dense_batch_pts_mapping_is_consistent_on_23976_media() {
        check_dense_pairing("/tmp/opencode/vc/23976_60s.mp4", 60_018, 24_000.0 / 1_001.0);
    }

    #[test]
    #[ignore] // real ffmpeg + prepared probe media
    fn dense_batch_pts_mapping_is_consistent_on_2997_media() {
        check_dense_pairing("/tmp/opencode/vc/2997_30s.mp4", 30_000, 30_000.0 / 1_001.0);
    }

    #[test]
    #[ignore] // real ffmpeg + prepared probe media (variable frame rate)
    fn dense_batch_pts_mapping_is_consistent_on_vfr_media() {
        check_dense_pairing("/tmp/opencode/vc/vfr_30s.mp4", 29_930, 30.0);
    }

    #[test]
    #[ignore] // real ffmpeg + prepared probe media
    fn dense_batch_decodes_multiple_ranges_in_one_child() {
        let path = "/tmp/opencode/vc/gop20_40s.mp4";
        if !std::path::Path::new(path).exists() {
            eprintln!("skipping: missing probe media {path}");
            return;
        }
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("skipping: ffmpeg missing");
            return;
        }
        let layout = Layout { fps: 10, slot_count: 400, duration_ms: 40_000 };
        let (tx, rx) = std::sync::mpsc::channel();
        let mut gen = spawn_dense_batch(DenseBatchRequest {
            generation: Generation(9),
            path: path.to_string(),
            layout,
            ranges: vec![
                Range { start_slot: 100, end_slot: 105 }, // 10.0-10.5
                Range { start_slot: 300, end_slot: 305 }, // 30.0-30.5
            ],
            keyframes_ms: vec![0, 20_000],
            threads: 1,
        }, tx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut slots = Vec::new();
        let mut done = false;
        while std::time::Instant::now() < deadline {
            while let Ok(item) = rx.try_recv() {
                match item {
                    GeneratedItem::DenseFrame(f) => slots.push(f.slot),
                    GeneratedItem::DenseBatchDone { .. } => done = true,
                    _ => {}
                }
            }
            if done && gen.is_finished() { break; }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        gen.cancel();
        slots.sort_unstable();
        slots.dedup();
        assert!(done, "batch should finish");
        let a: Vec<_> = slots.iter().copied().filter(|s| *s >= 100 && *s < 105).collect();
        let b: Vec<_> = slots.iter().copied().filter(|s| *s >= 300 && *s < 305).collect();
        assert!(!a.is_empty(), "missing first range: {:?}", slots);
        assert!(!b.is_empty(), "missing second range: {:?}", slots);
        assert!(slots.iter().all(|s| (*s >= 100 && *s < 105) || (*s >= 300 && *s < 305)), "unexpected slots: {:?}", slots);
    }

    #[test]
    #[ignore] // real ffmpeg + prepared probe media
    fn dense_batch_decodes_requested_slot_range() {
        let path = "/tmp/opencode/vc/gop20_40s.mp4";
        if !std::path::Path::new(path).exists() {
            eprintln!("skipping: missing probe media {path}");
            return;
        }
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("skipping: ffmpeg missing");
            return;
        }
        let layout = Layout { fps: 10, slot_count: 400, duration_ms: 40_000 };
        let (tx, rx) = std::sync::mpsc::channel();
        let mut gen = spawn_dense_batch(DenseBatchRequest {
            generation: Generation(7),
            path: path.to_string(),
            layout,
            ranges: vec![Range { start_slot: 100, end_slot: 110 }], // 10.0s..11.0s
            keyframes_ms: vec![0, 20_000],
            threads: 1,
        }, tx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut slots = Vec::new();
        let mut done = false;
        while std::time::Instant::now() < deadline {
            while let Ok(item) = rx.try_recv() {
                match item {
                    GeneratedItem::DenseFrame(f) => slots.push(f.slot),
                    GeneratedItem::DenseBatchDone { .. } => done = true,
                    _ => {}
                }
            }
            if done && gen.is_finished() { break; }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        gen.cancel();
        slots.sort_unstable();
        slots.dedup();
        assert!(done, "batch should finish");
        assert!(!slots.is_empty(), "should decode some frames");
        assert!(slots.iter().all(|s| *s >= 100 && *s < 110), "slots out of range: {:?}", slots);
        // should cover most of requested range
        assert!(slots.len() >= 8, "too few slots decoded: {:?}", slots);
    }

    #[test]
    #[ignore] // real ffmpeg + prepared probe media
    fn keyframe_scan_phase_a_produces_keyframes_for_long_gop_media() {
        let path = "/tmp/opencode/vc/gop20_40s.mp4";
        if !std::path::Path::new(path).exists() {
            eprintln!("skipping: missing probe media {path}");
            return;
        }
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            eprintln!("skipping: ffmpeg missing");
            return;
        }
        let (_w, _h) = probe_display_size(path).expect("display size");
        let layout = Layout { fps: 1, slot_count: 40, duration_ms: 40_000 };
        let (tx, rx) = std::sync::mpsc::channel();
        let mut gen = spawn_keyframe_scan(KeyframeScanRequest {
            generation: Generation(1),
            path: path.to_string(),
            layout,
            threads: 1,
            start_ms: None,
        }, tx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut keyframes = Vec::new();
        let mut complete = None;
        while std::time::Instant::now() < deadline {
            while let Ok(item) = rx.try_recv() {
                match item {
                    GeneratedItem::Keyframe { pts_ms, .. } => keyframes.push(pts_ms),
                    GeneratedItem::KeyframesComplete { keyframes_ms, .. } => { complete = Some(keyframes_ms); }
                    _ => {}
                }
            }
            if complete.is_some() && gen.is_finished() { break; }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        gen.cancel();
        let complete = complete.expect("scan completed");
        assert!(!complete.is_empty());
        assert!(complete.iter().all(|v| *v <= 41_000));
        // long GOP (~20s) should produce very few keyframes (typically 2 for 40s sample)
        assert!(complete.len() <= 5, "expected sparse keyframes, got {:?}", complete);
        assert!(keyframes.len() <= complete.len() + 2);
        // size probe succeeded
    }

    fn ffprobe_keyframe_count(path: &str) -> Option<usize> {
        let output = Command::new("ffprobe")
            .args([
                "-v", "error", "-select_streams", "v:0",
                "-show_entries", "frame=key_frame", "-of", "csv=p=0",
                &format!("file:{path}"),
            ])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout);
        Some(text.lines().filter(|line| line.trim().starts_with('1')).count())
    }

    #[test]
    #[ignore] // real ffmpeg + prepared probe media
    fn keyframe_scan_count_matches_ffprobe() {
        let path = "/tmp/opencode/vc/2997_30s.mp4";
        if !std::path::Path::new(path).exists() {
            eprintln!("skipping: missing probe media {path}");
            return;
        }
        let Some(duration_ms) = probe_duration_ms(path) else {
            eprintln!("skipping: ffprobe missing");
            return;
        };
        let expected = ffprobe_keyframe_count(path).expect("ffprobe keyframes");
        let layout = Layout::for_media(duration_ms, Some(30_000.0 / 1_001.0));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut gen = spawn_keyframe_scan(KeyframeScanRequest {
            generation: Generation(3),
            path: path.to_string(),
            layout,
            threads: 1,
            start_ms: None,
        }, tx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut complete = None;
        while std::time::Instant::now() < deadline {
            while let Ok(item) = rx.try_recv() {
                if let GeneratedItem::KeyframesComplete { keyframes_ms, .. } = item {
                    complete = Some(keyframes_ms);
                }
            }
            if complete.is_some() && gen.is_finished() { break; }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        gen.cancel();
        let complete = complete.expect("scan completed");
        assert_eq!(complete.len(), expected, "keyframe count must match ffprobe");
        let map = crate::storyboard::blocks::BlockMap::from_keyframes(&complete, layout.duration_ms);
        assert!(!map.is_empty());
        assert!(map.blocks().iter().any(|b| b.dense));
    }

    fn probe_duration_ms(path: &str) -> Option<u64> {
        let output = Command::new("ffprobe")
            .args(["-v","error","-show_entries","format=duration","-of","default=nw=1:nk=1", &format!("file:{path}")])
            .output().ok()?;
        let s: f64 = String::from_utf8_lossy(&output.stdout).trim().parse().ok()?;
        Some((s * 1000.0).round() as u64)
    }

    fn percentile(sorted: &[u128], p: usize) -> u128 {
        if sorted.is_empty() { return 0; }
        let idx = (p * (sorted.len() - 1)) / 100;
        sorted[idx]
    }

    /// Conventional median: average the two middle samples for even n.
    fn median(sorted: &[u128]) -> u128 {
        if sorted.is_empty() { return 0; }
        let mid = sorted.len() / 2;
        if sorted.len() % 2 == 1 {
            sorted[mid]
        } else {
            (sorted[mid - 1] + sorted[mid]) / 2
        }
    }

    fn report_stats(label: &str, values: &[u128]) {
        if values.is_empty() { eprintln!("{label}: no data"); return; }
        let mut sorted = values.to_vec();
        sorted.sort();
        let median = median(&sorted);
        let max = *sorted.last().unwrap();
        let min = *sorted.first().unwrap();
        eprintln!("{label}: n={} min={} ms median={} ms max={} ms values={:?}", sorted.len(), min, median, max, values);
        if sorted.len() >= 20 {
            eprintln!("{label}: p95={} ms", percentile(&sorted, 95));
        } else {
            eprintln!("{label}: p95=not reported (n < 20); report median+max");
        }
    }
}
