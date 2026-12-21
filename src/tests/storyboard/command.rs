//! Tests for `src/storyboard/command`.
use super::*;

fn has_pair(args: &[String], a: &str, b: &str) -> bool {
    args.windows(2).any(|w| w[0] == a && w[1] == b)
}

#[test]
fn probe_commands_use_file_prefix() {
    let fps = args(StoryboardCommand::ProbeSourceFps { path: "/tmp/a.mp4" });
    assert!(fps.iter().any(|arg| arg == "file:/tmp/a.mp4"));
    let fps = args(StoryboardCommand::ProbeSourceFps {
        path: "file:/tmp/a.mp4",
    });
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
