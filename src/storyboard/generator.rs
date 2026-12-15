//! ffmpeg-based storyboard generator: raw RGBA frames piped to RAM.
//!
//! One child process per coarse point (bisection order) and one sequential
//! fine pass. Everything is cancellable between steps; the child is always
//! killed and waited for, and stderr is null so its pipe can never fill.

use std::io::{BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use super::map::{bisection_order, frame_size_for, Layout, COARSE_POINTS};
use super::service::Generation;

/// One decoded RGBA frame (already cropped to the video aspect).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub rgba: Vec<u8>,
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

/// Running generator: cancels and joins on drop.
#[derive(Debug)]
pub struct Generator {
    cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Generator {
    /// Spawn the generation thread; frames are sent through `results`.
    pub fn spawn(request: GenerateRequest, results: Sender<GeneratedFrame>) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_cancel = cancel.clone();
        let handle = thread::spawn(move || run(request, results, thread_cancel));
        Self {
            cancel,
            handle: Some(handle),
        }
    }

    /// Ask the thread to stop and wait for the child to be reaped.
    pub fn cancel(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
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

/// ffmpeg arguments for one coarse point: one RGBA frame on stdout.
pub fn coarse_args(input: &str, time_s: f64, width: usize, height: usize) -> Vec<String> {
    [
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-threads",
        "1",
        // Exact seek: the frame must be the one at the requested time.
        "-ss",
        &format!("{time_s:.3}"),
        "-i",
        &format!("file:{input}"),
        "-map",
        "0:v:0",
        "-an",
        "-sn",
        "-dn",
        "-frames:v",
        "1",
        "-vf",
        &scale_filter(width, height),
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
        "pipe:1",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

/// ffmpeg arguments for the sequential fine pass (keyframes only).
pub fn fine_args(input: &str, interval_ms: u64, width: usize, height: usize) -> Vec<String> {
    let seconds = format!("{:.3}", interval_ms as f64 / 1000.0);
    let filter = format!("fps=1/{seconds},{}", scale_filter(width, height));
    [
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-threads",
        "1",
        "-i",
        &format!("file:{input}"),
        "-map",
        "0:v:0",
        "-an",
        "-sn",
        "-dn",
        "-vf",
        &filter,
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
        "pipe:1",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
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

/// Coarse slots: bisection order, capped at [`COARSE_POINTS`].
pub fn coarse_slots(slot_count: usize) -> Vec<usize> {
    bisection_order(slot_count)
        .into_iter()
        .take(COARSE_POINTS)
        .collect()
}

fn spawn_ffmpeg(args: &[String]) -> Option<Child> {
    Command::new("ffmpeg")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        // Never leave an unread pipe behind (deadlock risk).
        .stderr(Stdio::null())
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

fn run(request: GenerateRequest, results: Sender<GeneratedFrame>, cancel: Arc<AtomicBool>) {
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
    // Warm-up order: the dense sequential pass starts immediately (the first
    // minute is populated within seconds at ~10x realtime) while a couple of
    // coarse workers spread key points over the whole timeline.
    let slots = coarse_slots(context.layout.slot_count);
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        {
            let context = &context;
            let results = results.clone();
            let cancel = cancel.clone();
            scope.spawn(move || fine_pass(context, &results, &cancel));
        }
        let workers = std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(2)
            .saturating_sub(2)
            .clamp(1, COARSE_WORKERS_MAX);
        for _ in 0..workers {
            let context = &context;
            let results = results.clone();
            let cancel = cancel.clone();
            let slots = &slots;
            let next = &next;
            scope.spawn(move || loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(slot) = slots.get(index).copied() else {
                    break;
                };
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                extract_point(context, slot, &results, &cancel);
            });
        }
    });
}

/// Cap for coarse workers (the sequential pass already keeps a core busy).
const COARSE_WORKERS_MAX: usize = 2;

/// One exact key point: spawn a short ffmpeg, read one RGBA frame, reap it.
fn extract_point(
    context: &DecodeContext,
    slot: usize,
    results: &Sender<GeneratedFrame>,
    cancel: &AtomicBool,
) {
    let args = coarse_args(
        &context.path,
        context.layout.time_for_slot(slot),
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
    let mut rgba = vec![0u8; context.width * context.height * 4];
    let read = BufReader::new(stdout).read_exact(&mut rgba).is_ok();
    stop(child);
    if read && !cancel.load(Ordering::Relaxed) {
        let _ = results.send(GeneratedFrame {
            generation: context.generation,
            slot,
            width: context.width,
            height: context.height,
            frame: Frame { rgba },
        });
    }
}

/// Dense sequential pass: every frame at the fixed rate, slot by slot.
fn fine_pass(
    context: &DecodeContext,
    results: &Sender<GeneratedFrame>,
    cancel: &AtomicBool,
) {
    let args = fine_args(
        &context.path,
        context.layout.interval_ms,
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
    let mut reader = BufReader::new(stdout);
    let mut rgba = vec![0u8; context.width * context.height * 4];
    for slot in 0..context.layout.slot_count {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if reader.read_exact(&mut rgba).is_err() {
            break;
        }
        let _ = results.send(GeneratedFrame {
            generation: context.generation,
            slot,
            width: context.width,
            height: context.height,
            frame: Frame { rgba: rgba.clone() },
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
    fn coarse_args_extract_exactly_one_keyframe() {
        let args = coarse_args("/media/movie.mkv", 12.5, 160, 90);
        assert_eq!(args[0], "-nostdin");
        assert!(args.windows(2).any(|pair| pair == ["-ss", "12.500"]));
        assert!(args.windows(2).any(|pair| pair == ["-frames:v", "1"]));
        // Exact seek: no keyframe-only flags.
        assert!(!args.contains(&"-noaccurate_seek".to_string()));
        assert!(!args.contains(&"-skip_frame".to_string()));
        assert!(args.contains(&"file:/media/movie.mkv".to_string()));
        assert!(args.windows(2).any(|pair| pair == ["-f", "rawvideo"]));
        assert!(args.windows(2).any(|pair| pair == ["-pix_fmt", "rgba"]));
        assert_eq!(args.last().map(String::as_str), Some("pipe:1"));
        // No shell, one input.
        assert!(args.iter().all(|arg| !arg.contains(';')));
        assert_eq!(args.iter().filter(|arg| *arg == "-i").count(), 1);
    }

    #[test]
    fn fine_args_use_the_interval() {
        let args = fine_args("/media/movie.mkv", 200, 160, 90);
        assert!(!args.contains(&"-skip_frame".to_string()), "every frame is decoded");
        let filter = args
            .windows(2)
            .find(|pair| pair[0] == "-vf")
            .map(|pair| pair[1].clone())
            .unwrap();
        assert!(filter.starts_with("fps=1/0.200,"));
        assert!(filter.contains("scale=160:90"));
        // No per-point seek in the sequential pass.
        assert!(!args.contains(&"-ss".to_string()));
    }

    #[test]
    fn coarse_slots_are_capped_and_middle_first() {
        let slots = coarse_slots(600);
        assert_eq!(slots.len(), COARSE_POINTS);
        assert_eq!(slots[0], 300);
        let many = coarse_slots(10);
        assert_eq!(many[0], 5);
        assert_eq!(many.len(), 10);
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
        assert_eq!(first.frame.rgba.len(), first.width * first.height * 4);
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
        let started = std::time::Instant::now();
        generator.cancel();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "cancel must kill and reap ffmpeg"
        );
    }
}
