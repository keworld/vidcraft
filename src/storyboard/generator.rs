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

use super::map::{bisection_order, Layout, COARSE_POINTS, FRAME_BYTES, THUMB_H, THUMB_W};
use super::service::Generation;

/// One decoded RGBA frame of the fixed thumbnail size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub rgba: Vec<u8>,
}

impl Frame {
    /// Only frames of the fixed thumbnail size are accepted.
    pub fn new(rgba: Vec<u8>) -> Option<Self> {
        (rgba.len() == FRAME_BYTES).then_some(Self { rgba })
    }
}

/// One generated frame, stamped with the generation it belongs to.
#[derive(Debug, Clone)]
pub struct GeneratedFrame {
    pub generation: Generation,
    pub slot: usize,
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

/// Filter chain: square pixels, fit inside the thumbnail, centered pad.
pub fn scale_filter() -> String {
    format!(
        "scale=iw*sar:ih,setsar=1,\
         scale={THUMB_W}:{THUMB_H}:force_original_aspect_ratio=decrease,\
         pad={THUMB_W}:{THUMB_H}:(ow-iw)/2:(oh-ih)/2"
    )
}

/// ffmpeg arguments for one coarse point: one RGBA frame on stdout.
pub fn coarse_args(input: &str, time_s: f64) -> Vec<String> {
    [
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-threads",
        "1",
        "-noaccurate_seek",
        "-ss",
        &format!("{time_s:.3}"),
        "-skip_frame",
        "nokey",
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
        &scale_filter(),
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
pub fn fine_args(input: &str, interval_ms: u64) -> Vec<String> {
    let seconds = format!("{:.3}", interval_ms as f64 / 1000.0);
    let filter = format!("fps=1/{seconds},{}", scale_filter());
    [
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-threads",
        "1",
        "-skip_frame",
        "nokey",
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

fn run(request: GenerateRequest, results: Sender<GeneratedFrame>, cancel: Arc<AtomicBool>) {
    let layout = request.layout;
    for slot in coarse_slots(layout.slot_count) {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let args = coarse_args(&request.path, layout.time_for_slot(slot));
        let Some(mut child) = spawn_ffmpeg(&args) else {
            return;
        };
        let Some(stdout) = child.stdout.take() else {
            stop(child);
            return;
        };
        let mut rgba = vec![0u8; FRAME_BYTES];
        let read = BufReader::new(stdout).read_exact(&mut rgba).is_ok();
        stop(child);
        if read && !cancel.load(Ordering::Relaxed) {
            if let Some(frame) = Frame::new(rgba) {
                let _ = results.send(GeneratedFrame {
                    generation: request.generation,
                    slot,
                    frame,
                });
            }
        }
    }

    if cancel.load(Ordering::Relaxed) {
        return;
    }
    let args = fine_args(&request.path, layout.interval_ms);
    let Some(mut child) = spawn_ffmpeg(&args) else {
        return;
    };
    let Some(stdout) = child.stdout.take() else {
        stop(child);
        return;
    };
    let mut reader = BufReader::new(stdout);
    let mut rgba = vec![0u8; FRAME_BYTES];
    for slot in 0..layout.slot_count {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if reader.read_exact(&mut rgba).is_err() {
            break;
        }
        if let Some(frame) = Frame::new(rgba.clone()) {
            let _ = results.send(GeneratedFrame {
                generation: request.generation,
                slot,
                frame,
            });
        }
    }
    stop(child);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_fits_and_pads_the_fixed_size() {
        let filter = scale_filter();
        assert!(filter.contains("scale=160:90"));
        assert!(filter.contains("pad=160:90"));
        assert!(filter.contains("force_original_aspect_ratio=decrease"));
        assert!(filter.contains("setsar=1"));
    }

    #[test]
    fn coarse_args_extract_exactly_one_keyframe() {
        let args = coarse_args("/media/movie.mkv", 12.5);
        assert_eq!(args[0], "-nostdin");
        assert!(args.windows(2).any(|pair| pair == ["-ss", "12.500"]));
        assert!(args.windows(2).any(|pair| pair == ["-skip_frame", "nokey"]));
        assert!(args.windows(2).any(|pair| pair == ["-frames:v", "1"]));
        assert!(args.contains(&"file:/media/movie.mkv".to_string()));
        assert!(args.windows(2).any(|pair| pair == ["-f", "rawvideo"]));
        assert!(args.windows(2).any(|pair| pair == ["-pix_fmt", "rgba"]));
        assert_eq!(args.last().map(String::as_str), Some("pipe:1"));
        assert!(args.contains(&"-noaccurate_seek".to_string()));
        // No shell, one input.
        assert!(args.iter().all(|arg| !arg.contains(';')));
        assert_eq!(args.iter().filter(|arg| *arg == "-i").count(), 1);
    }

    #[test]
    fn fine_args_use_the_interval() {
        let args = fine_args("/media/movie.mkv", 12_000);
        assert!(args.windows(2).any(|pair| pair == ["-skip_frame", "nokey"]));
        let filter = args
            .windows(2)
            .find(|pair| pair[0] == "-vf")
            .map(|pair| pair[1].clone())
            .unwrap();
        assert!(filter.starts_with("fps=1/12.000,"));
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
        let layout = Layout::for_duration(20_000);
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
        assert_eq!(first.frame.rgba.len(), FRAME_BYTES);
        // The coarse pass is bisection-ordered: the middle slot comes first.
        assert_eq!(first.slot, layout.slot_count / 2);
        let started = std::time::Instant::now();
        generator.cancel();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "cancel must kill and reap ffmpeg"
        );
    }
}
