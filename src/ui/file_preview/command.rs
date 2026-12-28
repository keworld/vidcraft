//! How a self-generated preview is produced: the ffmpeg argv and its one
//! spawn point. Argument building is pure so it can be tested.

use std::path::Path;
use std::process::{Command, Stdio};

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn configure_child_command(cmd: &mut Command) {
    cmd.stdin(Stdio::null()).stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

/// Width of a self-generated preview (the grid cell is smaller).
pub(super) const PREVIEW_WIDTH: u32 = 256;
/// The external tool is named once, here.
const FFMPEG: &str = "ffmpeg";

/// ffmpeg arguments: one frame `seek_seconds` in, bounded to the preview
/// width.
pub(super) fn preview_args(path: &Path, seek_seconds: f64) -> Vec<String> {
    vec![
        "-nostdin".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-ss".to_string(),
        format!("{seek_seconds:.3}"),
        "-i".to_string(),
        format!("file:{}", path.display()),
        "-frames:v".to_string(),
        "1".to_string(),
        "-vf".to_string(),
        format!("scale={PREVIEW_WIDTH}:{PREVIEW_WIDTH}:force_original_aspect_ratio=decrease"),
        "-c:v".to_string(),
        "mjpeg".to_string(),
        "-q:v".to_string(),
        "4".to_string(),
        "-f".to_string(),
        "image2pipe".to_string(),
        "pipe:1".to_string(),
    ]
}

/// Decode one frame with ffmpeg. The frame is taken at the middle of the
/// duration: intros and logos live at the start, so the middle is always
/// representative. A video with nothing there retries from the start.
pub(super) fn generate_preview(path: &Path) -> Option<Vec<u8>> {
    let duration_ms =
        crate::storyboard::generator::probe_duration_ms(&path.to_string_lossy());
    let seek = duration_ms.map(|ms| ms as f64 / 2000.0).unwrap_or(10.0);
    let run = |seek_seconds: f64| -> Option<Vec<u8>> {
        let args = preview_args(path, seek_seconds);
        let mut cmd = Command::new(FFMPEG);
        cmd.args(&args);
        configure_child_command(&mut cmd);
        let output = cmd.output().ok()?;
        (!output.stdout.is_empty()).then_some(output.stdout)
    };
    run(seek).or_else(|| run(0.0))
}
