//! Tests for `src/storyboard/preview`.
use super::*;

#[test]
#[ignore] // real media + ffprobe/ffmpeg
fn hover_preview_plays_keyframes_from_real_media() {
    let path = "/tmp/opencode/vc/2997_30s.mp4";
    if !std::path::Path::new(path).exists() {
        eprintln!("skipping: missing probe media {path}");
        return;
    }
    let ctx = egui::Context::default();
    let mut main = StoryboardService::new();
    let mut preview = StoryboardService::new();
    let mut hover = HoverPreview::new();
    let item = HoveredItem {
        index: 3,
        path: path.to_string(),
    };
    let start = Instant::now();
    let mut image = None;
    for i in 0..200 {
        preview.poll();
        let now = start + Duration::from_millis(i * 50);
        if let Some(hit) = hover.update(&ctx, now, Some(&item), true, &mut main, &mut preview) {
            image = Some(hit);
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let image = image.expect("animation starts once enough keyframes exist");
    assert_eq!(image.index, 3);
    assert!(hover.is_active());
    // Leaving the item stops it and frees the preview RAM immediately.
    let _ = hover.update(
        &ctx,
        start + Duration::from_secs(30),
        None,
        true,
        &mut main,
        &mut preview,
    );
    assert!(!hover.is_active());
    assert_eq!(preview.keyframe_count(), 0);
}

#[test]
fn trim_drops_five_percent_at_both_ends_but_never_everything() {
    let pts: Vec<u64> = (0..100).collect();
    let kept = trimmed(&pts);
    assert_eq!(kept.len(), 90);
    assert_eq!(kept.first(), Some(&5));
    assert_eq!(kept.last(), Some(&94));
    // Very short lists lose nothing.
    assert_eq!(trimmed(&[1, 2, 3]), &[1, 2, 3]);
    assert_eq!(trimmed(&[1]), &[1]);
    // Explicit element type: linking serde_json via vidcraft-update adds
    // PartialEq<Value> for u64 and makes an untyped empty slice ambiguous.
    assert_eq!(trimmed(&[]), &[] as &[u64]);
    // Bounds: kept window, or the whole list when too little would remain.
    assert_eq!(trim_bounds(100, START_FRAMES), (5, 95));
    assert_eq!(trim_bounds(100, 95), (0, 100));
    assert_eq!(trim_bounds(3, START_FRAMES), (0, 3));
    assert_eq!(trim_bounds(0, START_FRAMES), (0, 0));
}

fn trimmed(pts: &[u64]) -> &[u64] {
    let (start, end) = trim_bounds(pts.len(), START_FRAMES);
    &pts[start..end]
}

impl HoverPreview {
    fn is_active(&self) -> bool {
        self.active.is_some()
    }
}

#[test]
fn a_non_file_never_starts_a_preview() {
    let ctx = egui::Context::default();
    let mut main = StoryboardService::new();
    let mut preview = StoryboardService::new();
    let mut hover = HoverPreview::new();
    let item = HoveredItem {
        index: 0,
        path: "/does/not/exist.mp4".to_string(),
    };
    let start = Instant::now();
    for step in 0..50 {
        let _ = hover.update(
            &ctx,
            start + Duration::from_millis(step * 50),
            Some(&item),
            true,
            &mut main,
            &mut preview,
        );
    }
    assert!(!hover.is_active());
    assert_eq!(hover.failed.as_deref(), Some("/does/not/exist.mp4"));
    assert!(hover.preparing.is_none());
}

#[test]
#[ignore] // real media + ffprobe/ffmpeg
fn probe_hover_start_never_blocks_the_ui_thread() {
    let path = "/tmp/opencode/vc/gop20_40s.mp4";
    if !std::path::Path::new(path).exists() {
        eprintln!("skipping: missing probe media {path}");
        return;
    }
    let ctx = egui::Context::default();
    let mut main = StoryboardService::new();
    let mut preview = StoryboardService::new();
    let mut hover = HoverPreview::new();
    let item = HoveredItem {
        index: 0,
        path: path.to_string(),
    };
    let start = Instant::now();
    let _ = hover.update(&ctx, start, Some(&item), true, &mut main, &mut preview);
    // Past the intent delay: this call starts the probe, which must only
    // spawn a thread (two synchronous ffprobe runs were ~140 ms).
    let measured = Instant::now();
    let _ = hover.update(
        &ctx,
        start + Duration::from_millis(500),
        Some(&item),
        true,
        &mut main,
        &mut preview,
    );
    let probe_start = measured.elapsed();
    let mut worst_poll = Duration::ZERO;
    let mut now = start + Duration::from_millis(500);
    for _ in 0..100 {
        now += Duration::from_millis(16);
        let measured = Instant::now();
        let _ = hover.update(&ctx, now, Some(&item), true, &mut main, &mut preview);
        worst_poll = worst_poll.max(measured.elapsed());
        std::thread::sleep(Duration::from_millis(5));
    }
    eprintln!(
        "PROBE hover probe_start={probe_start:?} worst_poll={worst_poll:?} active={}",
        hover.is_active()
    );
    assert!(
        probe_start < Duration::from_millis(20),
        "ffprobe ran on the UI thread: {probe_start:?}"
    );
}
