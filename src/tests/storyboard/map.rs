//! Tests for `src/storyboard/map`.
use super::*;

#[test]
fn layout_density_follows_the_duration() {
    // Calibration point: 35 min -> 3 frames/s (the probe-backed choice).
    assert_eq!(frames_per_second_for(35 * 60 * 1000, None), 3);
    let probe = Layout::for_media(35 * 60 * 1000, None);
    assert_eq!(probe.fps, 3);
    assert_eq!(probe.slot_count, 6300);
    // Short videos are dense (capped at the source frame rate)...
    assert_eq!(frames_per_second_for(2 * 60 * 1000, None), MAX_FPS);
    let short = Layout::for_media(2 * 60 * 1000, None);
    assert_eq!(short.fps, MAX_FPS);
    assert_eq!(short.slot_count, 3600);
    // ...long videos are sparse, down to the floor.
    assert_eq!(frames_per_second_for(2 * 60 * 60 * 1000, None), MIN_FPS);
    let movie = Layout::for_media(2 * 60 * 60 * 1000, None);
    assert_eq!(movie.fps, MIN_FPS);
    assert_eq!(movie.slot_count, 7200);
    // The source frame rate is the ceiling (no repeated frames).
    assert_eq!(frames_per_second_for(2 * 60 * 1000, Some(24.0)), 24);
    assert_eq!(frames_per_second_for(2 * 60 * 1000, Some(23.976)), 23);
    // A 60 fps source is honored up to what the duration model wants.
    assert_eq!(frames_per_second_for(2 * 60 * 1000, Some(60.0)), 39);
    assert_eq!(frames_per_second_for(2 * 60 * 1000, None), MAX_FPS);
    assert_eq!(frames_per_second_for(2 * 60 * 1000, Some(0.0)), MAX_FPS);
    // Broken metadata stays bounded.
    assert_eq!(
        frames_per_second_for(10_000, Some(1000.0)),
        MAX_SOURCE_FPS as u32
    );
    // Never outside the bounds.
    for minutes in [1, 5, 10, 35, 60, 120, 240] {
        let fps = frames_per_second_for(minutes * 60 * 1000, None);
        assert!((MIN_FPS..=MAX_FPS).contains(&fps), "{minutes} min -> {fps}");
    }
    // Degenerate durations still give one usable slot.
    let tiny = Layout::for_media(0, None);
    assert_eq!(tiny.slot_count, 1);
    assert_eq!(tiny.fps, MAX_FPS);
}

#[test]
fn frame_size_is_a_fifth_of_the_video_and_keeps_its_aspect() {
    // Exactly the examples: one fifth, same aspect, no padding.
    assert_eq!(frame_size_for(1920.0, 1080.0), (384, 216));
    assert_eq!(frame_size_for(1080.0, 720.0), (216, 144));
    // 4:3 and portrait follow the source, not a fixed box.
    assert_eq!(frame_size_for(640.0, 480.0), (128, 96));
    let (width, height) = frame_size_for(1080.0, 1920.0);
    assert_eq!((width, height), (216, 384));
    // Even dimensions (MJPEG 4:2:0) without distorting the aspect.
    let (width, height) = frame_size_for(1366.0, 768.0);
    assert_eq!((width % 2, height % 2), (0, 0));
    assert!((width as f64 / height as f64 - 1366.0 / 768.0).abs() < 0.02);
    // Invalid metadata falls back to 1080p at one fifth, never zero.
    assert_eq!(frame_size_for(f64::NAN, 0.0), (384, 216));
    for (w, h) in [(320.0, 240.0), (3840.0, 2160.0), (1.0, 1.0)] {
        let (tw, th) = frame_size_for(w, h);
        assert!(tw >= 2 && th >= 2, "{w}x{h} -> {tw}x{th}");
        assert!(tw <= ((w / 5.0).round() as usize).max(2) + 1);
    }
}
