//! Tests for `src/storyboard/generator`.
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
    assert_eq!(
        reader.next_image(),
        Some(vec![0xff, 0xd8, 1, 2, 3, 0xff, 0xd9])
    );
    assert_eq!(
        reader.next_image(),
        Some(vec![0xff, 0xd8, 4, 5, 0xff, 0xd9])
    );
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
                GeneratedItem::KeyframesComplete { .. } => complete = Some(keyframes.clone()),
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
    assert!(
        complete.len() <= 5,
        "expected sparse keyframes, got {:?}",
        complete
    );
    assert!(keyframes.len() <= complete.len() + 2);
}

fn ffprobe_keyframe_count(path: &str) -> Option<usize> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "frame=key_frame",
            "-of",
            "csv=p=0",
            &format!("file:{path}"),
        ])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    Some(
        text.lines()
            .filter(|line| line.trim().starts_with('1'))
            .count(),
    )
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
    let mut keyframes = Vec::new();
    let mut complete = false;
    while std::time::Instant::now() < deadline {
        while let Ok(item) = rx.try_recv() {
            match item {
                GeneratedItem::Keyframe { pts_ms, .. } => keyframes.push(pts_ms),
                GeneratedItem::KeyframesComplete { .. } => complete = true,
            }
        }
        if complete && gen.is_finished() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    gen.cancel();
    assert!(complete, "scan completed");
    assert_eq!(
        keyframes.len(),
        expected,
        "keyframe count must match ffprobe"
    );
    let layout = Layout::for_media(30_000, Some(30_000.0 / 1_001.0));
    assert!(layout.slot_count > 0);
}
