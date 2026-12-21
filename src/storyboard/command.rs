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
#[path = "../tests/storyboard/command.rs"]
mod tests;
