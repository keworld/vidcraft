//! ffmpeg-based storyboard generator: raw RGBA frames piped to RAM.
//!
//! Two cooperating passes: a background sequential fill, and a demand-first
//! window around whatever the user is reviewing on the seek bar. Everything is
//! cancellable; every child is always killed and waited for.

use std::io::BufReader;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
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

/// Everything the generator thread needs for one media.
#[derive(Debug, Clone)]
pub struct GenerateRequest {
    pub generation: Generation,
    pub path: String,
    pub layout: Layout,
}

/// Latest position the user is reviewing on the seek bar. Demand-first
/// scheduling: it is served before any background work.
#[derive(Debug, Default)]
struct Demand {
    state: Mutex<DemandState>,
    wake: Condvar,
}

#[derive(Debug, Default)]
struct DemandState {
    time: Option<f64>,
    /// Set under the same lock as the condvar: no lost wake-up on shutdown.
    cancelled: bool,
}

impl Demand {
    fn set(&self, time: f64) {
        if let Ok(mut state) = self.state.lock() {
            state.time = Some(time);
            self.wake.notify_all();
        }
    }

    fn peek(&self) -> Option<f64> {
        self.state.lock().ok().and_then(|state| state.time)
    }

    /// Wake the worker and make it exit. Must be called before joining the
    /// generator thread, or the waiter would never wake up.
    fn cancel(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.cancelled = true;
            self.wake.notify_all();
        }
    }

    /// Block until a demand arrives or the generator is cancelled.
    fn wait(&self) -> Option<f64> {
        let mut state = self.state.lock().ok()?;
        loop {
            if state.cancelled {
                return None;
            }
            if let Some(time) = state.time.take() {
                return Some(time);
            }
            state = self.wake.wait(state).ok()?;
        }
    }
}

/// Running generator: cancels and joins on drop.
#[derive(Debug)]
pub struct Generator {
    cancel: Arc<AtomicBool>,
    demand: Arc<Demand>,
    handle: Option<JoinHandle<()>>,
}

impl Generator {
    /// Spawn the generation thread; frames are sent through `results`.
    pub fn spawn(request: GenerateRequest, results: Sender<GeneratedFrame>) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let demand = Arc::new(Demand::default());
        let thread_cancel = cancel.clone();
        let thread_demand = demand.clone();
        let handle = thread::spawn(move || run(request, results, thread_cancel, thread_demand));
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

    /// Ask the thread to stop and wait for the child to be reaped.
    pub fn cancel(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        // Wake the demand worker: it may be parked on the condvar.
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

/// ffmpeg arguments for the sequential fine pass.
pub fn fine_args(input: &str, fps: u32, width: usize, height: usize) -> Vec<String> {
    let filter = format!("fps={fps},{}", scale_filter(width, height));
    let threads = fine_pass_threads().to_string();
    [
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-threads",
        threads.as_str(),
        "-i",
        &format!("file:{input}"),
        "-map",
        "0:v:0",
        "-an",
        "-sn",
        "-dn",
        "-vf",
        &filter,
        "-c:v",
        "mjpeg",
        "-q:v",
        "5",
        "-f",
        "image2pipe",
        "pipe:1",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

/// Source frame rate of the first video stream, from ffprobe.
pub fn probe_source_fps(path: &str) -> Option<f64> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=r_frame_rate",
            "-of",
            "csv=p=0",
            path,
        ])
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

/// Display aspect ratio of the first video stream, from ffprobe.
pub fn probe_display_aspect(path: &str) -> Option<f64> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height,sample_aspect_ratio",
            "-of",
            "csv=p=0",
            path,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    parse_probe_csv(&String::from_utf8_lossy(&output.stdout))
}

/// Parse ffprobe `width,height,sar` into a display aspect ratio.
pub fn parse_probe_csv(text: &str) -> Option<f64> {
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
    Some(width * sar / height)
}

fn spawn_ffmpeg(args: &[String]) -> Option<Child> {
    // stderr null: never leave an unread pipe behind (deadlock risk).
    spawn_ffmpeg_stream(args, Stdio::null())
}

/// Like [`spawn_ffmpeg`], but stderr is piped for the showinfo PTS stream.
fn spawn_ffmpeg_with_stderr(args: &[String]) -> Option<Child> {
    spawn_ffmpeg_stream(args, Stdio::piped())
}

fn spawn_ffmpeg_stream(args: &[String], stderr: Stdio) -> Option<Child> {
    Command::new("ffmpeg")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(stderr)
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
}

fn run(
    request: GenerateRequest,
    results: Sender<GeneratedFrame>,
    cancel: Arc<AtomicBool>,
    demand: Arc<Demand>,
) {
    let Some(display_aspect) = probe_display_aspect(&request.path) else {
        // Unusable media/ffprobe: stop quietly, no fallback decode.
        return;
    };
    let (width, height) = frame_size_for(display_aspect);
    let context = DecodeContext {
        path: request.path,
        layout: request.layout,
        generation: request.generation,
        width,
        height,
    };
    // The background fill runs all the time; the demand worker preempts it
    // whenever the user looks somewhere on the seek bar.
    std::thread::scope(|scope| {
        {
            let context = &context;
            let results = results.clone();
            let cancel = cancel.clone();
            scope.spawn(move || fine_pass(context, &results, &cancel));
        }
        {
            let context = &context;
            let demand = &demand;
            let results = results.clone();
            let cancel = cancel.clone();
            scope.spawn(move || demand_worker(context, demand, &results, &cancel));
        }
    });
}

/// Decoder threads of the background sequential pass: one per core minus
/// one for playback, capped at 4. Measured on 1080p (fps=3 output): 2 threads
/// 1221 ms, 3 threads 997 ms (-18 %), 4 threads 985 ms (-19 %); more threads
/// do not help. The demand decoders stay single-threaded.
fn fine_pass_threads() -> usize {
    let cores = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(2);
    decode_threads_for(cores)
}

/// Pure mapping from available CPU cores to background decode threads.
/// One core is reserved for playback; result is clamped to [1, 4].
/// The cap-at-4 choice is an assumption measured only on a 4-core machine.
pub fn decode_threads_for(cores: usize) -> usize {
    cores.saturating_sub(1).clamp(1, 4)
}

/// Serves the hovered window first: the user is looking there.
fn demand_worker(
    context: &DecodeContext,
    demand: &Demand,
    results: &Sender<GeneratedFrame>,
    cancel: &AtomicBool,
) {
    while !cancel.load(Ordering::Relaxed) {
        let Some(center) = demand.wait() else {
            return;
        };
        extract_point(context, center, demand, results, cancel);
    }
}

/// Serves the hovered position: decode from the nearest keyframe and emit
/// exactly the frame of that slot. One image per hovered position - no
/// speculative range.
fn extract_point(
    context: &DecodeContext,
    center: f64,
    demand: &Demand,
    results: &Sender<GeneratedFrame>,
    cancel: &AtomicBool,
) {
    let target = context.layout.slot_for_time(center);
    let args = window_args(
        &context.path,
        center,
        context.width,
        context.height,
        context.layout.fps,
    );
    let Some(mut child) = spawn_ffmpeg_with_stderr(&args) else {
        return;
    };
    let Some(stdout) = child.stdout.take() else {
        stop(child);
        return;
    };
    let (pts_sender, pts_receiver) = std::sync::mpsc::channel();
    let reader = child.stderr.take().map(|stderr| {
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if let Some(pts) = parse_showinfo_pts(&line) {
                    if pts_sender.send(pts).is_err() {
                        break;
                    }
                }
            }
        })
    });
    let mut stdout = JpegReader::new(BufReader::new(stdout));
    loop {
        if cancel.load(Ordering::Relaxed)
            || demand
                .peek()
                .is_some_and(|next| (next - center).abs() > 1e-6)
        {
            break;
        }
        let Some(data) = stdout.next_image() else {
            break;
        };
        let Ok(pts) = pts_receiver.recv() else {
            break;
        };
        let Some(slot) = slot_for_pts(pts, context.layout.slot_count, context.layout.fps) else {
            continue;
        };
        // The keyframe lead-in is decoded on the way; only the slot the user
        // points at is kept.
        if slot < target {
            continue;
        }
        if slot == target {
            let _ = results.send(GeneratedFrame {
                generation: context.generation,
                slot,
                width: context.width,
                height: context.height,
                frame: Frame { data },
            });
        }
        break;
    }
    stop(child);
    if let Some(reader) = reader {
        let _ = reader.join();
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
    // Epsilon: a PTS exactly on a boundary must not fall into the previous
    // slot because of floating point.
    let slot = (pts * fps as f64 + 1e-6).floor() as usize;
    (slot < slot_count).then_some(slot)
}

/// ffmpeg arguments for a demand window: absolute PTS (copyts) are printed by
/// showinfo so each output frame can be mapped to its exact slot.
pub fn window_args(
    input: &str,
    start_s: f64,
    width: usize,
    height: usize,
    fps: u32,
) -> Vec<String> {
    let filter = format!("fps={fps},{},showinfo", scale_filter(width, height));
    [
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "info",
        "-threads",
        "1",
        // Start at the nearest keyframe instead of decoding and discarding.
        "-noaccurate_seek",
        "-ss",
        &format!("{start_s:.3}"),
        "-copyts",
        "-i",
        &format!("file:{input}"),
        "-map",
        "0:v:0",
        "-an",
        "-sn",
        "-dn",
        "-vf",
        &filter,
        "-c:v",
        "mjpeg",
        "-q:v",
        "5",
        "-f",
        "image2pipe",
        "pipe:1",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

/// Dense sequential pass: every frame at the fixed rate, slot by slot.
fn fine_pass(
    context: &DecodeContext,
    results: &Sender<GeneratedFrame>,
    cancel: &AtomicBool,
) {
    let args = fine_args(
        &context.path,
        context.layout.fps,
        context.width,
        context.height,
    );
    let Some(mut child) = spawn_ffmpeg(&args) else {
        return;
    };
    let Some(stdout) = child.stdout.take() else {
        stop(child);
        return;
    };
    let mut reader = JpegReader::new(BufReader::new(stdout));
    for slot in 0..context.layout.slot_count {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Some(data) = reader.next_image() else {
            break;
        };
        let _ = results.send(GeneratedFrame {
            generation: context.generation,
            slot,
            width: context.width,
            height: context.height,
            frame: Frame { data },
        });
    }
    stop(child);
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn ffprobe_csv_gives_the_display_aspect() {
        assert!((parse_probe_csv("1920,1080,1:1\n").unwrap() - 16.0 / 9.0).abs() < 1e-6);
        // Non-square pixels are honored.
        assert!((parse_probe_csv("720,480,4:3").unwrap() - 2.0).abs() < 1e-6);
        // Missing/invalid SAR means square pixels.
        assert!((parse_probe_csv("640,480\n").unwrap() - 4.0 / 3.0).abs() < 1e-6);
        assert!((parse_probe_csv("640,480,N/A").unwrap() - 4.0 / 3.0).abs() < 1e-6);
        assert_eq!(parse_probe_csv("0,480,1:1"), None);
        assert_eq!(parse_probe_csv(""), None);
    }


    #[test]
    fn fine_args_use_the_interval() {
        let args = fine_args("/media/movie.mkv", 3, 160, 90);
        assert!(!args.contains(&"-skip_frame".to_string()), "every frame is decoded");
        let filter = args
            .windows(2)
            .find(|pair| pair[0] == "-vf")
            .map(|pair| pair[1].clone())
            .unwrap();
        assert!(filter.starts_with("fps=3,"));
        assert!(filter.contains("scale=160:90"));
        // No per-point seek in the sequential pass.
        assert!(!args.contains(&"-ss".to_string()));
    }


    #[test]
    fn cancelling_demand_wakes_a_parked_worker() {
        // Regression: cancel() joined the generator while the demand worker
        // was parked on the condvar forever -> UI deadlock on media change.
        let demand = Arc::new(Demand::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let waiter = demand.clone();
        std::thread::spawn(move || {
            let _ = tx.send(waiter.wait());
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        demand.cancel();
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(2)),
            Ok(None),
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
    fn decode_threads_for_respects_boundaries() {
        // 1 core -> keep at least 1 decode thread.
        assert_eq!(decode_threads_for(1), 1);
        // 2 cores -> reserve 1 for playback.
        assert_eq!(decode_threads_for(2), 1);
        // 4 cores -> 3 decode threads (measured sweet spot on a 4-core machine).
        assert_eq!(decode_threads_for(4), 3);
        // 8 cores -> capped at 4 (cap is an assumption, measured only on a 4-core machine).
        assert_eq!(decode_threads_for(8), 4);
    }

    #[test]
    fn window_args_carry_copyts_and_showinfo() {
        let args = window_args("/media/movie.mkv", 8.0, 160, 90, 3);
        assert!(args.windows(2).any(|pair| pair == ["-ss", "8.000"]));
        assert!(args.contains(&"-copyts".to_string()));
        assert!(args.contains(&"-noaccurate_seek".to_string()));
        let filter = args
            .windows(2)
            .find(|pair| pair[0] == "-vf")
            .map(|pair| pair[1].clone())
            .unwrap();
        assert!(filter.starts_with("fps=3,"));
        assert!(filter.ends_with(",showinfo"));
        assert!(filter.contains("scale=160:90"));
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

    /// Phase 2.0 baseline harness (old architecture, before gap scheduler).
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
        eprintln!("=== Phase 2.0 baseline harness (old architecture) ===");
        eprintln!("media={path}");
        eprintln!("duration_ms={duration_ms} source_fps={source_fps:?} layout_fps={} slots={}", layout.fps, layout.slot_count);
        eprintln!("runs={runs} (same process/session)");
        eprintln!("measurement_point=cursor->frame = demand() call -> matching GeneratedFrame on channel (no texture/UI)");

        // --- Coverage time (no cursor). "Pass thuần" equivalent on old arch:
        // time from spawn to all slots observed on channel.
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
        report_stats("coverage_ms(no_cursor_old_arch)", &coverage_ms);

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
            let mut restart_counts: Vec<usize> = Vec::new(); // demand calls issued (proxy; old arch has no restart concept)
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
            eprintln!("{label} demands_per_run={restart_counts:?} (old arch: 1 demand per visited slot; no restart concept)");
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

    fn report_stats(label: &str, values: &[u128]) {
        if values.is_empty() { eprintln!("{label}: no data"); return; }
        let mut sorted = values.to_vec();
        sorted.sort();
        let median = percentile(&sorted, 50);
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
