//! How a self-generated preview is produced: the ffmpeg argv and its one
//! spawn point. Argument building is pure so it can be tested.

use std::path::Path;

/// Width of a self-generated preview (the grid cell is smaller).
pub(super) const PREVIEW_WIDTH: u32 = 256;
/// Where in the video the preview frame is taken (past the intro).
const PREVIEW_SEEK_S: &str = "10.0";
/// The external tool is named once, here.
const FFMPEG: &str = "ffmpeg";

/// ffmpeg arguments: one frame ten seconds in, bounded to the preview width.
pub(super) fn preview_args(path: &Path) -> Vec<String> {
    vec![
        "-nostdin".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-ss".to_string(),
        PREVIEW_SEEK_S.to_string(),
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

/// Decode one frame with ffmpeg. A very short video has nothing at the seek
/// point, so it retries from the start.
pub(super) fn generate_preview(path: &Path) -> Option<Vec<u8>> {
    let run = |seek_zero: bool| -> Option<Vec<u8>> {
        let args = if seek_zero {
            let mut args = preview_args(path);
            if let Some(index) = args.iter().position(|arg| arg == "-ss") {
                args[index + 1] = "0".to_string();
            }
            args
        } else {
            preview_args(path)
        };
        let output = std::process::Command::new(FFMPEG)
            .args(&args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        (!output.stdout.is_empty()).then_some(output.stdout)
    };
    run(false).or_else(|| run(true))
}
