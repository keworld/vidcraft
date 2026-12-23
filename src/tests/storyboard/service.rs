//! Tests for `src/storyboard/service`.
use crate::storyboard::cache::StoredMeta;
use crate::storyboard::types::Frame;

use super::buffer::StoryboardBuffer;
use super::persist::{cleanup_paths, legacy_cache_paths};
use super::textures::{jpeg_to_rgba, TEXTURE_WINDOW};
use super::*;

/// 16x9 solid red JPEG (q5), generated once with ffmpeg.
const TINY_JPEG: &[u8] = &[
    0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x02, 0x00, 0x00, 0x01,
    0x00, 0x01, 0x00, 0x00, 0xff, 0xfe, 0x00, 0x10, 0x4c, 0x61, 0x76, 0x63, 0x36, 0x33, 0x2e, 0x32,
    0x34, 0x2e, 0x31, 0x30, 0x30, 0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x08, 0x0a, 0x0a, 0x0b, 0x0a,
    0x0b, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x0d, 0x10, 0x0f, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10,
    0x10, 0x10, 0x10, 0x10, 0x12, 0x12, 0x12, 0x15, 0x15, 0x15, 0x12, 0x12, 0x12, 0x10, 0x10, 0x12,
    0x12, 0x14, 0x14, 0x15, 0x15, 0x17, 0x17, 0x17, 0x15, 0x15, 0x15, 0x15, 0x17, 0x17, 0x19, 0x19,
    0x19, 0x1e, 0x1e, 0x1c, 0x1c, 0x23, 0x23, 0x24, 0x2b, 0x2b, 0x33, 0xff, 0xc4, 0x00, 0x4c, 0x00,
    0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x06, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x06, 0x07, 0x10, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x11, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x09,
    0x00, 0x10, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x00, 0x03, 0x11, 0x00, 0xff, 0xda, 0x00, 0x0c,
    0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00, 0x8b, 0x00, 0x4d, 0x7f, 0x7f, 0xff,
    0xd9,
];

/// The service now shares one cache handle (Rc<RefCell<..>>) with callers.
fn shared_cache(
    path: &std::path::Path,
) -> Option<std::rc::Rc<std::cell::RefCell<StoryboardCache>>> {
    StoryboardCache::open(path, 1024 * 1024)
        .ok()
        .map(|cache| std::rc::Rc::new(std::cell::RefCell::new(cache)))
}

fn ctx() -> egui::Context {
    egui::Context::default()
}

/// Run one egui pass so the one-frame decode pipeline advances.
fn next_pass<T>(ctx: &egui::Context, mut f: impl FnMut(&egui::Context) -> T) -> T {
    let mut value = None;
    let mut output = ctx.run_ui(egui::RawInput::default(), |ctx| {
        value = Some(f(ctx));
    });
    output.textures_delta.clear();
    value.expect("pass ran")
}

/// Lookup over two passes: request, then settle.
fn lookup_frame(
    ctx: &egui::Context,
    service: &mut StoryboardService,
    time: f64,
) -> Option<ThumbnailHit> {
    next_pass(ctx, |ctx| service.lookup(ctx, time));
    next_pass(ctx, |ctx| service.lookup(ctx, time))
}

/// Texture request over two passes: request, then settle.
fn texture_frame(
    ctx: &egui::Context,
    service: &mut StoryboardService,
    pts: u64,
) -> Option<egui::TextureHandle> {
    next_pass(ctx, |ctx| service.texture_for_keyframe(ctx, pts));
    next_pass(ctx, |ctx| service.texture_for_keyframe(ctx, pts))
}

fn frame() -> Frame {
    Frame {
        data: TINY_JPEG.to_vec(),
    }
}

fn service_with(layout: Layout, key: &str) -> StoryboardService {
    let mut service = StoryboardService::new();
    service.buffer.reset(key.to_string(), layout, Generation(1));
    service.next_generation = 1;
    service
}

#[test]
fn keyframes_stay_sorted_and_nearest_is_exact() {
    let layout = Layout {
        fps: 10,
        slot_count: 300,
        duration_ms: 30_000,
    };
    let mut service = service_with(layout, "1111222233334444");
    for pts in [20_000u64, 0, 10_000] {
        assert!(service
            .buffer
            .store_keyframe(Generation(1), pts, 16, 9, frame()));
    }
    // Duplicate PTS is ignored.
    assert!(!service
        .buffer
        .store_keyframe(Generation(1), 10_000, 16, 9, frame()));
    // Stale generation is ignored.
    assert!(!service
        .buffer
        .store_keyframe(Generation(2), 15_000, 16, 9, frame()));

    assert_eq!(service.buffer.nearest_keyframe(0), Some(0));
    assert_eq!(service.buffer.nearest_keyframe(4_999), Some(0));
    assert_eq!(service.buffer.nearest_keyframe(5_001), Some(10_000));
    assert_eq!(service.buffer.nearest_keyframe(14_999), Some(10_000));
    assert_eq!(service.buffer.nearest_keyframe(15_001), Some(20_000));
    assert_eq!(service.buffer.nearest_keyframe(99_000), Some(20_000));
}

#[test]
fn lookup_is_a_ram_keyframe_with_an_on_demand_texture() {
    let layout = Layout {
        fps: 10,
        slot_count: 300,
        duration_ms: 30_000,
    };
    let mut service = service_with(layout, "1111222233334444");
    service
        .buffer
        .store_keyframe(Generation(1), 10_000, 16, 9, frame());
    service
        .buffer
        .store_keyframe(Generation(1), 20_000, 16, 9, frame());
    let ctx = ctx();
    let hit = lookup_frame(&ctx, &mut service, 12.0).expect("keyframe hit");
    assert_eq!(hit.time, 10.0);
    let hit = lookup_frame(&ctx, &mut service, 25.0).expect("keyframe hit");
    assert_eq!(hit.time, 20.0);
    // No keyframe at all: no image.
    let mut empty = service_with(layout, "5555666677778888");
    empty.buffer = StoryboardBuffer::new();
    assert!(lookup_frame(&ctx, &mut empty, 1.0).is_none());
}

#[test]
fn lookup_does_not_chase_the_moving_scan_frontier() {
    let layout = Layout {
        fps: 10,
        slot_count: 600,
        duration_ms: 60_000,
    };
    let mut service = service_with(layout, "9999000011112222");
    service.phase = Phase::Scan;
    service
        .buffer
        .store_keyframe(Generation(1), 0, 16, 9, frame());
    service
        .buffer
        .store_keyframe(Generation(1), 5_000, 16, 9, frame());
    service.scanned_to_ms = 5_000;
    let ctx = ctx();
    // Behind the frontier the answer is already stable.
    assert!(service.can_preview(3.0));
    assert_eq!(
        lookup_frame(&ctx, &mut service, 3.0).map(|hit| hit.time),
        Some(5.0)
    );
    // Ahead of it: no image while the scan is still moving (the tooltip
    // keeps the cursor time instead of following the frontier).
    assert!(!service.can_preview(20.0));
    assert!(lookup_frame(&ctx, &mut service, 20.0).is_none());
    // The frontier advancing must not change the answer for a still cursor.
    service
        .buffer
        .store_keyframe(Generation(1), 15_000, 16, 9, frame());
    service.scanned_to_ms = 15_000;
    assert!(lookup_frame(&ctx, &mut service, 20.0).is_none());
    // Once the scan is complete the nearest keyframe is shown.
    service.keyframes_complete = true;
    service.phase = Phase::Done;
    service.scanned_to_ms = layout.duration_ms;
    assert_eq!(
        lookup_frame(&ctx, &mut service, 20.0).map(|hit| hit.time),
        Some(15.0)
    );
}

#[test]
fn active_media_is_pinned_in_the_cache_until_reset() {
    let dir = std::env::temp_dir().join(format!("vidcraft-storyboard-pin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    let cache_path = dir.join("cache.db");
    let mut service = StoryboardService::new();
    service.set_cache(shared_cache(&cache_path));
    service.set_pins_active_media(true);
    // No real media needed: the scan child fails its probe and exits.
    service.set_media(
        "/nonexistent/movie.mp4",
        "0123456789abcdef",
        1_000,
        Some(30.0),
    );
    {
        let cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache reopen");
        assert!(
            cache.is_pinned("0123456789abcdef"),
            "active media must be pinned"
        );
    }
    service.reset();
    {
        let cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache reopen");
        assert!(!cache.is_pinned("0123456789abcdef"), "reset must unpin");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn media_key_identifies_the_active_storyboard() {
    let layout = Layout {
        fps: 10,
        slot_count: 300,
        duration_ms: 30_000,
    };
    let service = service_with(layout, "abcdefabcdefabcd");
    assert_eq!(service.media_key(), Some("abcdefabcdefabcd"));
}

#[test]
fn only_a_texture_window_is_kept_on_the_gpu() {
    let layout = Layout {
        fps: 10,
        slot_count: 300,
        duration_ms: 30_000,
    };
    let mut service = service_with(layout, "1111222233334444");
    for i in 0..(TEXTURE_WINDOW + 20) {
        let pts = i as u64 * 100;
        service
            .buffer
            .store_keyframe(Generation(1), pts, 16, 9, frame());
    }
    let ctx = ctx();
    for i in 0..(TEXTURE_WINDOW + 20) {
        let pts = i as u64 * 100;
        assert!(texture_frame(&ctx, &mut service, pts).is_some());
    }
    assert!(service.textures.len() <= TEXTURE_WINDOW);
    // The oldest keys were evicted from the window (JPEGs stay in RAM).
    assert!(service.buffer.frame_at(0).is_some());
}

#[test]
fn poll_stores_keyframes_with_a_budget_and_ignores_stale_generations() {
    let layout = Layout {
        fps: 10,
        slot_count: 300,
        duration_ms: 30_000,
    };
    let mut service = service_with(layout, "1111222233334444");
    for i in 0..RESULT_BUDGET {
        let _ = service.result_tx.send(GeneratedItem::Keyframe {
            generation: Generation(1),
            pts_ms: i as u64 * 100,
            width: 16,
            height: 9,
            frame: frame(),
        });
    }
    // One more than the budget is processed per poll.
    let _ = service.result_tx.send(GeneratedItem::Keyframe {
        generation: Generation(1),
        pts_ms: 500_000,
        width: 16,
        height: 9,
        frame: frame(),
    });
    service.poll();
    assert_eq!(service.loaded(), RESULT_BUDGET);
    // Stale generation is dropped.
    let _ = service.result_tx.send(GeneratedItem::Keyframe {
        generation: Generation(9),
        pts_ms: 1,
        width: 16,
        height: 9,
        frame: frame(),
    });
    service.poll();
    assert_eq!(service.loaded(), RESULT_BUDGET + 1);
}

#[test]
fn keyframe_completion_persists_meta_and_watermark() {
    let layout = Layout {
        fps: 10,
        slot_count: 300,
        duration_ms: 30_000,
    };
    let dir =
        std::env::temp_dir().join(format!("vidcraft-storyboard-kfonly-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    let cache_path = dir.join("cache.db");
    let mut service = service_with(layout, "0123456789abcdef");
    service.set_cache(shared_cache(&cache_path));
    service.phase = Phase::Scan;
    service.path = Some("/tmp/in.mp4".to_string());
    service
        .result_tx
        .send(GeneratedItem::Keyframe {
            generation: Generation(1),
            pts_ms: 5_000,
            width: 16,
            height: 9,
            frame: frame(),
        })
        .unwrap();
    service
        .result_tx
        .send(GeneratedItem::KeyframesComplete {
            generation: Generation(1),
        })
        .unwrap();
    service.poll();
    assert!(service.keyframes_complete);
    assert_eq!(service.phase, Phase::Done);

    let mut cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache reopen");
    let cached = cache.load("0123456789abcdef", layout).expect("cached");
    assert!(cached.meta.keyframes_complete);
    assert_eq!(cached.meta.keyframes, vec![5_000]);
    assert_eq!(cached.meta.keyframes_scanned_to_ms, layout.duration_ms);
    assert_eq!(cached.keyframes.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn complete_cache_restores_without_a_scanner() {
    let layout = Layout::for_media(3_000, Some(30.0));
    let dir = std::env::temp_dir().join(format!(
        "vidcraft-storyboard-restore-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    let cache_path = dir.join("cache.db");
    {
        let mut cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache");
        cache
            .checkpoint(
                "0123456789abcdef",
                layout,
                (16, 9),
                &[(0, &frame())],
                &StoredMeta {
                    keyframes: vec![0],
                    keyframes_complete: true,
                    keyframes_scanned_to_ms: layout.duration_ms,
                },
            )
            .expect("store");
    }
    let mut service = StoryboardService::new();
    service.set_cache(shared_cache(&cache_path));
    service.set_media(
        "/tmp/in.mp4",
        "0123456789abcdef",
        layout.duration_ms,
        Some(30.0),
    );
    assert!(service.scanner.is_none(), "complete cache needs no child");
    assert_eq!(service.phase, Phase::Done);
    assert_eq!(service.loaded(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn legacy_entry_is_treated_as_stale_and_rescanned() {
    let layout = Layout {
        fps: 10,
        slot_count: 30,
        duration_ms: 3_000,
    };
    let dir =
        std::env::temp_dir().join(format!("vidcraft-storyboard-legacy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    let cache_path = dir.join("cache.db");
    {
        let cache = crate::cache::open(&cache_path).expect("raw cache");
        // Old-model rows: a storyboard row without storyboard_meta.
        cache
                .execute(
                    "INSERT INTO storyboards (key, fps, slot_count, duration_ms, thumb_w, thumb_h, bytes, last_used)
                     VALUES ('0123456789abcdef', 10, 30, 3000, 16, 9, 0, 0)",
                    [],
                )
                .expect("insert legacy");
    }
    let mut service = StoryboardService::new();
    service.set_cache(shared_cache(&cache_path));
    service.set_media(
        "/tmp/in.mp4",
        "0123456789abcdef",
        layout.duration_ms,
        Some(30.0),
    );
    assert!(
        service.phase == Phase::Scan,
        "legacy entry must trigger a scan"
    );
    assert!(service.scanner.is_some());
    service.disable();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disable_clears_runtime_state_without_writing_cache() {
    let layout = Layout {
        fps: 10,
        slot_count: 30,
        duration_ms: 3_000,
    };
    let dir = std::env::temp_dir().join(format!(
        "vidcraft-storyboard-disable-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    let cache_path = dir.join("cache.db");
    let mut service = service_with(layout, "0123456789abcdef");
    service.set_cache(shared_cache(&cache_path));
    service
        .buffer
        .store_keyframe(Generation(1), 0, 16, 9, frame());
    service.disable();
    assert_eq!(service.loaded(), 0);
    assert!(service.media_key().is_none());
    let mut cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache reopen");
    assert!(cache.load("0123456789abcdef", layout).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn incomplete_scan_persists_watermark_for_resume() {
    let layout = Layout {
        fps: 10,
        slot_count: 300,
        duration_ms: 30_000,
    };
    let dir =
        std::env::temp_dir().join(format!("vidcraft-storyboard-resume-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    let cache_path = dir.join("cache.db");
    let mut service = service_with(layout, "0011223344556677");
    service.set_cache(shared_cache(&cache_path));
    service.phase = Phase::Scan;
    service.path = Some("/tmp/in.mp4".to_string());
    service
        .result_tx
        .send(GeneratedItem::Keyframe {
            generation: Generation(1),
            pts_ms: 12_000,
            width: 16,
            height: 9,
            frame: frame(),
        })
        .unwrap();
    service.poll();
    service.checkpoint();

    let mut cache = StoryboardCache::open(&cache_path, 1024 * 1024).expect("cache reopen");
    let cached = cache.load("0011223344556677", layout).expect("cached");
    assert!(!cached.meta.keyframes_complete);
    assert_eq!(cached.meta.keyframes_scanned_to_ms, 12_000);
    assert_eq!(cached.meta.keyframes, vec![12_000]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn jpeg_frames_decode_to_rgba() {
    let (width, height, rgba) = jpeg_to_rgba(TINY_JPEG).unwrap();
    assert_eq!((width, height), (16, 9));
    assert_eq!(rgba.len(), 16 * 9 * 4);
    // The sample is solid red.
    assert!(rgba[0] > 200 && rgba[1] < 60 && rgba[2] < 60, "{rgba:?}");
    assert_eq!(jpeg_to_rgba(&[1, 2, 3]), None);
}

#[test]
fn legacy_cache_cleanup_is_an_exact_allowlist() {
    let root = std::env::temp_dir().join(format!("vidcraft-legacy-cleanup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let xdg = root.join("xdg");
    let home = root.join("home");
    let temp = root.join("tmp");
    let legacy = xdg.join("VidCraft").join("thumbnails");
    std::fs::create_dir_all(&legacy).unwrap();
    // A sibling VidCraft directory that is NOT the thumbnail cache.
    let unrelated = xdg.join("VidCraft").join("keep-me");
    std::fs::create_dir_all(&unrelated).unwrap();

    let paths = legacy_cache_paths(Some(&xdg), Some(&home), &temp);
    assert_eq!(paths.len(), 3, "xdg + home + temp candidates");
    let removed = cleanup_paths(&paths);
    assert_eq!(removed, vec![legacy.clone()]);
    assert!(!legacy.exists());
    assert!(unrelated.exists(), "unrelated user files are never removed");
    let _ = std::fs::remove_dir_all(&root);
}

impl StoryboardService {
    /// Keyframes held in RAM.
    fn loaded(&self) -> usize {
        self.buffer.loaded_keyframes()
    }
}

#[test]
fn keyframe_decode_is_pipelined_one_frame() {
    let ctx = ctx();
    let layout = Layout::for_media(20_000, Some(30.0));
    let mut service = StoryboardService::new();
    let key = crate::file_id::key_for(std::path::Path::new("/media/probe.mkv"));
    service.buffer.reset(key, layout, Generation(1));
    service
        .buffer
        .store_keyframe(Generation(1), 0, 16, 9, frame());
    let lookup = |service: &mut StoryboardService| {
        let mut hit = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ctx| {
            hit = service.lookup(ctx, 0.0);
        });
        output.textures_delta.clear();
        hit
    };
    // First frame: the decode is requested but nothing can be shown yet.
    assert!(lookup(&mut service).is_none());
    // Next frame: the previous request is settled before returning, so the
    // image is exactly one frame late, never more.
    assert!(lookup(&mut service).is_some());
    // Cached afterwards.
    assert!(lookup(&mut service).is_some());
}

/// Probe: how long the UI thread blocks when a scan is paused, resumed or
/// dropped (the hover preview does this on every item change).
/// Run: cargo test --release probe_scan_stop_blocking -- --ignored --nocapture
#[test]
#[ignore] // real ffmpeg + prepared probe media
fn probe_scan_stop_blocking() {
    let path = "/tmp/opencode/vc/gop20_40s.mp4";
    if !std::path::Path::new(path).exists() {
        eprintln!("skipping: missing probe media {path}");
        return;
    }
    let mut service = StoryboardService::new();
    service.set_threads(1);
    service.set_media(path, "probe-key", 40_000, Some(30.0));
    std::thread::sleep(std::time::Duration::from_millis(400));
    let started = std::time::Instant::now();
    service.pause_scan();
    let pause = started.elapsed();
    let started = std::time::Instant::now();
    service.resume_scan();
    let resume = started.elapsed();
    std::thread::sleep(std::time::Duration::from_millis(400));
    let started = std::time::Instant::now();
    service.reset();
    let reset = started.elapsed();
    eprintln!("PROBE pause={pause:?} resume={resume:?} reset={reset:?}");

    // Same operations with the persistent cache attached (the real app's
    // configuration): a pause checkpoints the keyframes decoded so far.
    let cache_path = std::env::temp_dir().join("vidcraft-probe-storyboard.db");
    let _ = std::fs::remove_file(&cache_path);
    let mut service = StoryboardService::new();
    service.set_threads(1);
    service.set_cache(shared_cache(&cache_path));
    service.set_media(path, "probe-key-cached", 40_000, Some(30.0));
    std::thread::sleep(std::time::Duration::from_millis(600));
    let started = std::time::Instant::now();
    service.pause_scan();
    let pause_cached = started.elapsed();
    let started = std::time::Instant::now();
    service.resume_scan();
    let resume_cached = started.elapsed();
    std::thread::sleep(std::time::Duration::from_millis(600));
    let started = std::time::Instant::now();
    service.reset();
    let reset_cached = started.elapsed();
    eprintln!(
        "PROBE cached: pause={pause_cached:?} resume={resume_cached:?} reset={reset_cached:?}"
    );
    let _ = std::fs::remove_file(&cache_path);
}
