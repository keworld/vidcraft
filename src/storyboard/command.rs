//! Pure argv builder for storyboard ffmpeg/ffprobe commands.
//!
//! This is the single source for storyboard command-line arguments. It does
//! no I/O and does not spawn processes.

/// Storyboard command request.
#[derive(Debug, Clone, PartialEq)]
pub enum StoryboardCommand<'a> {
    ProbeSourceFps {
        path: &'a str,
    },
    ProbeDisplaySize {
        path: &'a str,
    },
    ProbeDuration {
        path: &'a str,
    },
    /// Scan keyframes only. Emits MJPEG frames for I-frames.
    ///
    /// `start_ms` resumes the scan after a watermark: `-ss` seeks there and
    /// `-copyts` keeps the original timestamps.
    KeyframeScan {
        path: &'a str,
        start_ms: Option<u64>,
        width: usize,
        height: usize,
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
        // Never duplicate frames to reach CFR: timestamps must stay 1:1 with
        // the decoded keyframes (the PTS is the keyframe identity).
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
        StoryboardCommand::ProbeDuration { path } => vec![
            "-v".into(),
            "error".into(),
            "-show_entries".into(),
            "format=duration".into(),
            "-of".into(),
            "default=nw=1:nk=1".into(),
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
                format!("scale=iw*sar:ih,setsar=1,scale={width}:{height},showinfo"),
                "-map".into(),
                "0:v:0".into(),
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
    fn probe_commands_use_file_prefix() {
        let fps = args(StoryboardCommand::ProbeSourceFps { path: "/tmp/a.mp4" });
        assert!(fps.iter().any(|arg| arg == "file:/tmp/a.mp4"));
        let fps = args(StoryboardCommand::ProbeSourceFps { path: "file:/tmp/a.mp4" });
        assert_eq!(fps.iter().filter(|arg| arg.starts_with("file:")).count(), 1);
        let size = args(StoryboardCommand::ProbeDisplaySize { path: "/tmp/a.mp4" });
        assert!(size.iter().any(|arg| arg == "file:/tmp/a.mp4"));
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
        assert!(!args.iter().any(|a| a == "-ss"));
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
        assert!(has_pair(&args, "-fps_mode", "passthrough"));
    }

    #[test]
    fn threads_are_clamped() {
        let argv = args(StoryboardCommand::KeyframeScan {
            path: "/tmp/a.mp4",
            start_ms: None,
            width: 384,
            height: 216,
            threads: 99,
        });
        assert!(has_pair(&argv, "-threads", "8"));
        let argv = args(StoryboardCommand::KeyframeScan {
            path: "/tmp/a.mp4",
            start_ms: None,
            width: 384,
            height: 216,
            threads: 0,
        });
        assert!(has_pair(&argv, "-threads", "1"));
    }
}
