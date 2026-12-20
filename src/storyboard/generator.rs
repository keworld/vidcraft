//! ffmpeg-based storyboard generator: the keyframe grid piped to RAM.
//!
//! One ffmpeg child at a time scans the I-frames of the media
//! (`-skip_frame nokey`) and streams them as JPEG + PTS. Everything is
//! cancellable; every child is always killed and waited for.

use std::io::BufReader;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use super::map::frame_size_for;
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

/// Keyframe scan output.
#[derive(Debug, Clone)]
pub enum GeneratedItem {
    /// One keyframe JPEG with its exact PTS.
    Keyframe {
        generation: Generation,
        pts_ms: u64,
        width: usize,
        height: usize,
        frame: Frame,
    },
    /// The scan reached EOF (or its resume watermark produced nothing).
    KeyframesComplete {
        generation: Generation,
        keyframes_ms: Vec<u64>,
    },
}

/// Upper bound for the configurable decoder threads (Preferences).
pub const MAX_DECODE_THREADS: usize = 8;

/// One running keyframe scan: cancels and joins on drop.
#[derive(Debug)]
pub struct KeyframeScanner {
    cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl KeyframeScanner {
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

impl Drop for KeyframeScanner {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(Debug, Clone)]
pub struct KeyframeScanRequest {
    pub generation: Generation,
    pub path: String,
    pub threads: usize,
    /// Resume watermark: skip frames before this PTS (from the cache).
    pub start_ms: Option<u64>,
}

fn stop_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

pub fn spawn_keyframe_scan(
    request: KeyframeScanRequest,
    results: Sender<GeneratedItem>,
) -> KeyframeScanner {
    let cancel = Arc::new(AtomicBool::new(false));
    let thread_cancel = cancel.clone();
    let handle = thread::spawn(move || {
        run_keyframe_scan(request, results, thread_cancel);
    });
    KeyframeScanner {
        cancel,
        handle: Some(handle),
    }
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

fn run_keyframe_scan(
    request: KeyframeScanRequest,
    results: Sender<GeneratedItem>,
    cancel: Arc<AtomicBool>,
) {
    let Some((display_width, display_height)) = probe_display_size(&request.path) else {
        return;
    };
    let (width, height) = frame_size_for(display_width, display_height);
    let args = super::command::args(super::command::StoryboardCommand::KeyframeScan {
        path: &request.path,
        start_ms: request.start_ms,
        width,
        height,
        threads: request.threads.clamp(1, MAX_DECODE_THREADS),
    });
    let Some(mut child) = spawn_ffmpeg(&args) else {
        return;
    };
    let Some(stdout) = child.stdout.take() else {
        stop_child(&mut child);
        return;
    };
    let stderr = child.stderr.take();
    let (tx, rx) = std::sync::mpsc::channel::<(f64, Vec<u8>)>();
    let reader = thread::spawn(move || pump_pairs(stdout, stderr, tx));

    let mut keyframes_ms: Vec<u64> = Vec::new();
    let resume_floor_ms = request.start_ms.unwrap_or(0);
    let mut saw_any = false;
    while !cancel.load(Ordering::Relaxed) {
        match rx.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok((pts, data)) => {
                if !pts.is_finite() || pts < 0.0 {
                    continue;
                }
                let pts_ms = (pts * 1000.0).round() as u64;
                if resume_floor_ms > 0 && pts_ms < resume_floor_ms {
                    continue;
                }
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
                if reader.is_finished() {
                    break;
                }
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
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    keyframes_ms.sort_unstable();
    keyframes_ms.dedup();
    // If a resumed scan produced nothing (watermark near EOF), still report
    // completion: the service merges with what it already had.
    let _ = saw_any;
    let _ = results.send(GeneratedItem::KeyframesComplete {
        generation: request.generation,
        keyframes_ms,
    });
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

/// Media duration in milliseconds, from ffprobe.
pub fn probe_duration_ms(path: &str) -> Option<u64> {
    let args = super::command::args(super::command::StoryboardCommand::ProbeDuration { path });
    let output = Command::new("ffprobe")
        .args(&args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let seconds: f64 = String::from_utf8_lossy(&output.stdout).trim().parse().ok()?;
    if !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    Some((seconds * 1000.0).round() as u64)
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

/// Spawn the storyboard child. stderr is piped for the showinfo PTS stream
/// and always drained by a reader thread (no unread-pipe deadlock).
fn spawn_ffmpeg(args: &[String]) -> Option<Child> {
    Command::new("ffmpeg")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storyboard::map::Layout;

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
        assert_eq!(parse_probe_csv("720,576,16:15"), Some((768.0, 576.0)));
        assert_eq!(parse_probe_csv("0,0,1:1"), None);
    }

    #[test]
    fn jpeg_stream_is_split_into_complete_images() {
        // Two tiny "JPEGs": SOI, payload, EOI.
        let stream: Vec<u8> = [
            &[0xff, 0xd8, 1, 2, 3, 0xff, 0xd9][..],
            &[0xff, 0xd8, 4, 5, 0xff, 0xd9][..],
            &[0xff, 0xd9][..],
        ]
        .concat();
        let mut reader = JpegReader::new(std::io::Cursor::new(stream));
        assert_eq!(reader.next_image(), Some(vec![0xff, 0xd8, 1, 2, 3, 0xff, 0xd9]));
        assert_eq!(reader.next_image(), Some(vec![0xff, 0xd8, 4, 5, 0xff, 0xd9]));
        assert_eq!(reader.next_image(), None);
    }

    #[test]
    fn showinfo_pts_are_parsed() {
        let line = "[Parsed_showinfo_0 @ 0x55] n:   0 pts:      0 pts_time:0       duration:1 duration_time:0.0333333 fmt:yuv420p";
        assert_eq!(parse_showinfo_pts(line), Some(0.0));
        let line = "[Parsed_showinfo_0 @ 0x55] n:  10 pts:  10000 pts_time:12.345  duration:1";
        assert_eq!(parse_showinfo_pts(line), Some(12.345));
        assert_eq!(parse_showinfo_pts("no pts here"), None);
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
        let _ = probe_display_size(path).expect("display size");
        let (tx, rx) = std::sync::mpsc::channel();
        let mut gen = spawn_keyframe_scan(
            KeyframeScanRequest {
                generation: Generation(1),
                path: path.to_string(),
                threads: 1,
                start_ms: None,
            },
            tx,
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut keyframes = Vec::new();
        let mut complete = None;
        while std::time::Instant::now() < deadline {
            while let Ok(item) = rx.try_recv() {
                match item {
                    GeneratedItem::Keyframe { pts_ms, .. } => keyframes.push(pts_ms),
                    GeneratedItem::KeyframesComplete { keyframes_ms, .. } => {
                        complete = Some(keyframes_ms)
                    }
                }
            }
            if complete.is_some() && gen.is_finished() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        gen.cancel();
        let complete = complete.expect("scan completed");
        assert!(!complete.is_empty());
        assert!(complete.iter().all(|v| *v <= 41_000));
        // long GOP (~20s) should produce very few keyframes (typically 2 for 40s sample)
        assert!(complete.len() <= 5, "expected sparse keyframes, got {:?}", complete);
        assert!(keyframes.len() <= complete.len() + 2);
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
        let expected = ffprobe_keyframe_count(path).expect("ffprobe keyframes");
        let (tx, rx) = std::sync::mpsc::channel();
        let mut gen = spawn_keyframe_scan(
            KeyframeScanRequest {
                generation: Generation(3),
                path: path.to_string(),
                threads: 1,
                start_ms: None,
            },
            tx,
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut complete = None;
        while std::time::Instant::now() < deadline {
            while let Ok(item) = rx.try_recv() {
                if let GeneratedItem::KeyframesComplete { keyframes_ms, .. } = item {
                    complete = Some(keyframes_ms);
                }
            }
            if complete.is_some() && gen.is_finished() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        gen.cancel();
        let complete = complete.expect("scan completed");
        assert_eq!(complete.len(), expected, "keyframe count must match ffprobe");
        let layout = Layout::for_media(30_000, Some(30_000.0 / 1_001.0));
        assert!(layout.slot_count > 0);
    }
}
