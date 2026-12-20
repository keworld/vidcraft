//! Pure argv builder for storyboard ffmpeg/ffprobe commands.
//!
//! This is the single source for storyboard command-line arguments. It does
//! no I/O and does not spawn processes.

use super::policy::Range;

/// Storyboard command request.
#[derive(Debug, Clone, PartialEq)]
pub enum StoryboardCommand<'a> {
    ProbeSourceFps {
        path: &'a str,
    },
    ProbeDisplaySize {
        path: &'a str,
    },
    /// Phase A: scan keyframes only. Emits MJPEG frames for I-frames.
    KeyframeScan {
        path: &'a str,
        start_ms: Option<u64>,
        width: usize,
        height: usize,
        threads: usize,
    },
    /// Phase B: decode dense slot ranges. `ranges` are slot ranges `[start,end)`.
    /// `keyframes_ms` is used to pick a decode start at/before each range start (D12).
    DenseRanges {
        path: &'a str,
        ranges: &'a [Range],
        keyframes_ms: &'a [u64],
        width: usize,
        height: usize,
        fps: u32,
        threads: usize,
    },
}

fn clamp_threads(threads: usize) -> usize {
    threads.clamp(1, crate::storyboard::generator::MAX_DECODE_THREADS)
}

fn push_common_input_head(args: &mut Vec<String>, threads: usize) {
    args.extend([
        "-nostdin".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "info".to_string(),
        "-threads".to_string(),
        clamp_threads(threads).to_string(),
    ]);
}

fn push_mjpeg_output(args: &mut Vec<String>) {
    args.extend([
        // The muxer must never duplicate frames to reach CFR: with concat the
        // segment timestamps have gaps, and vsync duplication would emit
        // thousands of copies of the last frame (they map to wrong slots).
        "-fps_mode".to_string(),
        "passthrough".to_string(),
        "-an".to_string(),
        "-sn".to_string(),
        "-dn".to_string(),
        "-c:v".to_string(),
        "mjpeg".to_string(),
        "-q:v".to_string(),
        "5".to_string(),
        "-f".to_string(),
        "image2pipe".to_string(),
        "pipe:1".to_string(),
    ]);
}

fn file_arg(path: &str) -> String {
    if path.starts_with("file:") {
        path.to_string()
    } else {
        format!("file:{path}")
    }
}

fn fmt_seconds(value: f64) -> String {
    // Keep enough precision for slot/fps math while staying stable/readable.
    // Trim trailing zeros.
    let mut s = format!("{value:.9}");
    while s.contains('.') && s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.push('0');
    }
    s
}

fn range_times(range: Range, fps: u32, keyframes_ms: &[u64]) -> (f64, f64) {
    let fps_f = fps.max(1) as f64;
    let start_target_s = range.start_slot as f64 / fps_f;
    let end_s = range.end_slot as f64 / fps_f;
    // D12: decode from at/before range start; prefer nearest keyframe at/before start.
    let mut decode_start_s = start_target_s;
    let start_target_ms = (start_target_s * 1000.0).round() as u64;
    for &kf in keyframes_ms {
        let kf_s = kf as f64 / 1000.0;
        if kf <= start_target_ms && kf_s <= start_target_s {
            decode_start_s = kf_s;
        }
    }
    // keep a small safety margin to avoid boundary miss
    decode_start_s = (decode_start_s - 0.001).max(0.0);
    let duration_s = (end_s - decode_start_s).max(0.0);
    (decode_start_s, duration_s)
}

/// Build argv for a storyboard command.
pub fn args(command: StoryboardCommand<'_>) -> Vec<String> {
    match command {
        StoryboardCommand::ProbeSourceFps { path } => vec![
            "-v".into(),
            "error".into(),
            "-select_streams".into(),
            "v:0".into(),
            "-show_entries".into(),
            "stream=r_frame_rate".into(),
            "-of".into(),
            "csv=p=0".into(),
            file_arg(path),
        ],
        StoryboardCommand::ProbeDisplaySize { path } => vec![
            "-v".into(),
            "error".into(),
            "-select_streams".into(),
            "v:0".into(),
            "-show_entries".into(),
            "stream=width,height,sample_aspect_ratio".into(),
            "-of".into(),
            "csv=p=0".into(),
            file_arg(path),
        ],
        StoryboardCommand::KeyframeScan {
            path,
            start_ms,
            width,
            height,
            threads,
        } => {
            let mut out = Vec::new();
            push_common_input_head(&mut out, threads);
            out.extend(["-skip_frame".into(), "nokey".into(), "-copyts".into()]);
            if let Some(ms) = start_ms {
                out.extend(["-ss".into(), fmt_seconds(ms as f64 / 1000.0)]);
            }
            out.extend(["-i".into(), file_arg(path)]);
            // passthrough is mandatory with skip_frame nokey to avoid CFR duplication.
            out.extend([
                "-vf".into(),
                format!(
                    "scale=iw*sar:ih,setsar=1,scale={width}:{height},showinfo"
                ),
                "-map".into(),
                "0:v:0".into(),
            ]);
            push_mjpeg_output(&mut out);
            out
        }
        StoryboardCommand::DenseRanges {
            path,
            ranges,
            keyframes_ms,
            width,
            height,
            fps,
            threads,
        } => {
            let mut out = Vec::new();
            push_common_input_head(&mut out, threads);
            if ranges.len() <= 1 {
                let (start_s, duration_s) = ranges
                    .first()
                    .copied()
                    .map(|r| range_times(r, fps, keyframes_ms))
                    .unwrap_or((0.0, 0.0));
                out.extend([
                    "-ss".into(),
                    fmt_seconds(start_s),
                    "-t".into(),
                    fmt_seconds(duration_s),
                    "-copyts".into(),
                    "-i".into(),
                    file_arg(path),
                    "-vf".into(),
                    format!(
                        "fps=fps={fps},scale=iw*sar:ih,setsar=1,scale={width}:{height},showinfo"
                    ),
                    "-map".into(),
                    "0:v:0".into(),
                ]);
                push_mjpeg_output(&mut out);
                return out;
            }

            for &range in ranges {
                let (start_s, duration_s) = range_times(range, fps, keyframes_ms);
                out.extend([
                    "-ss".into(),
                    fmt_seconds(start_s),
                    "-t".into(),
                    fmt_seconds(duration_s),
                    "-copyts".into(),
                    "-i".into(),
                    file_arg(path),
                ]);
            }
            let mut filter = String::new();
            for i in 0..ranges.len() {
                filter.push_str(&format!(
                    "[{i}:v]fps=fps={fps},scale=iw*sar:ih,setsar=1,scale={width}:{height},showinfo[v{i}];"
                ));
            }
            for i in 0..ranges.len() {
                filter.push_str(&format!("[v{i}]"));
            }
            filter.push_str(&format!("concat=n={}:v=1:a=0[out]", ranges.len()));
            out.extend([
                "-filter_complex".into(),
                filter,
                "-map".into(),
                "[out]".into(),
            ]);
            push_mjpeg_output(&mut out);
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_pair(args: &[String], a: &str, b: &str) -> bool {
        args.windows(2).any(|w| w[0] == a && w[1] == b)
    }

    #[test]
    fn keyframe_scan_has_required_flags() {
        let args = args(StoryboardCommand::KeyframeScan {
            path: "/tmp/a.mp4",
            start_ms: None,
            width: 384,
            height: 216,
            threads: 1,
        });
        assert!(has_pair(&args, "-skip_frame", "nokey"));
        assert!(has_pair(&args, "-fps_mode", "passthrough"));
        assert!(args.iter().any(|a| a == "-copyts"));
        assert!(args.iter().any(|a| a == "file:/tmp/a.mp4"));
        assert!(args.iter().any(|a| a.contains("showinfo")));
        assert!(args.iter().any(|a| a.contains("scale=384:216")));
        assert!(!args.iter().any(|a| a.contains("start_time")));
    }

    #[test]
    fn keyframe_scan_can_resume_from_watermark() {
        let args = args(StoryboardCommand::KeyframeScan {
            path: "/tmp/a.mp4",
            start_ms: Some(12_500),
            width: 384,
            height: 216,
            threads: 1,
        });
        assert!(has_pair(&args, "-ss", "12.5"));
        assert!(has_pair(&args, "-skip_frame", "nokey"));
    }

    #[test]
    fn dense_ranges_single_uses_vf_and_slot_math() {
        let range = Range { start_slot: 30, end_slot: 41 }; // fps 10 => 3.0s, 1.1s
        let args = args(StoryboardCommand::DenseRanges {
            path: "/tmp/a.mp4",
            ranges: &[range],
            keyframes_ms: &[],
            width: 160,
            height: 90,
            fps: 10,
            threads: 3,
        });
        // no keyframes: starts slightly before target (safety margin) but never negative
        assert!(has_pair(&args, "-ss", "2.999"));
        assert!(has_pair(&args, "-t", "1.101"));
        assert!(has_pair(&args, "-threads", "3"));
        assert!(has_pair(&args, "-fps_mode", "passthrough"));
        assert!(has_pair(&args, "-vf", "fps=fps=10,scale=iw*sar:ih,setsar=1,scale=160:90,showinfo"));
        assert!(!args.iter().any(|a| a == "-filter_complex"));
        assert!(!args.iter().any(|a| a.contains("start_time")));
    }

    #[test]
    fn dense_ranges_multi_uses_concat_and_no_start_time() {
        let ranges = [
            Range { start_slot: 0, end_slot: 10 },
            Range { start_slot: 100, end_slot: 120 },
            Range { start_slot: 200, end_slot: 210 },
        ];
        let args = args(StoryboardCommand::DenseRanges {
            path: "file:/tmp/a.mp4",
            ranges: &ranges,
            keyframes_ms: &[],
            width: 384,
            height: 216,
            fps: 10,
            threads: 99, // clamps
        });
        assert!(has_pair(&args, "-threads", "8"));
        assert_eq!(args.iter().filter(|a| a.as_str() == "-i").count(), 3);
        let filter = args.windows(2).find(|w| w[0] == "-filter_complex").unwrap()[1].clone();
        assert!(filter.contains("concat=n=3:v=1:a=0[out]"));
        assert!(filter.contains("[0:v]fps=fps=10"));
        assert!(filter.contains("[1:v]fps=fps=10"));
        assert!(filter.contains("[2:v]fps=fps=10"));
        assert!(!filter.contains("start_time"));
        assert!(has_pair(&args, "-map", "[out]"));
        assert!(has_pair(&args, "-fps_mode", "passthrough"));
    }

    #[test]
    fn probe_commands_use_file_prefix() {
        let fps = args(StoryboardCommand::ProbeSourceFps { path: "x.mkv" });
        assert_eq!(fps.last().unwrap(), "file:x.mkv");
        let size = args(StoryboardCommand::ProbeDisplaySize { path: "file:y.mkv" });
        assert_eq!(size.last().unwrap(), "file:y.mkv");
    }
}
