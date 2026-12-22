//! Tests for `src/visualizer/mod.rs`.
use super::*;
use crate::settings::keys;
use std::time::Duration;

fn settings() -> Settings {
    Settings::with_defaults()
}

fn media(path: &str, has_video: bool) -> MediaInput {
    MediaInput {
        path: path.to_string(),
        stream: None,
        external: None,
        has_video,
    }
}

fn input(media: Option<MediaInput>) -> FrameInput {
    FrameInput {
        now: Instant::now(),
        media,
        audio_pts: Some(0.0),
        position: 0.0,
        speed: 1.0,
        paused: false,
        idle: false,
        seeking: false,
        generation: 0,
    }
}

#[test]
fn starts_disabled() {
    let visualizer = Visualizer::new(&settings());
    assert_eq!(visualizer.state, State::Disabled);
    assert!(!visualizer.active());
}

#[test]
fn a_real_video_disables_it() {
    let settings = settings();
    let mut visualizer = Visualizer::new(&settings);
    visualizer.update(input(Some(media("/media/movie.mkv", true))), &settings);
    assert_eq!(visualizer.state, State::Disabled);
    assert!(!visualizer.active());
}

#[test]
fn the_user_can_turn_it_off() {
    let mut settings = settings();
    settings.set(keys::VISUALIZER_ENABLED, false);
    let mut visualizer = Visualizer::new(&settings);
    visualizer.update(input(Some(media("/music/song.mp3", false))), &settings);
    assert_eq!(visualizer.state, State::Disabled);
}

#[test]
fn an_idle_player_disables_it() {
    let settings = settings();
    let mut visualizer = Visualizer::new(&settings);
    let mut frame = input(Some(media("/music/song.mp3", false)));
    frame.idle = true;
    visualizer.update(frame, &settings);
    assert_eq!(visualizer.state, State::Disabled);
}

#[test]
fn network_audio_falls_back_instead_of_decoding() {
    let settings = settings();
    let mut visualizer = Visualizer::new(&settings);
    let repaint = visualizer.update(
        input(Some(media("https://example.com/song.mp3", false))),
        &settings,
    );
    assert_eq!(visualizer.state, State::Fallback);
    assert!(visualizer.active());
    // Static fallback: no repaint is scheduled by the visualizer.
    assert_eq!(repaint, None);
}

#[test]
fn network_schemes_are_detected() {
    assert!(is_network_media("http://example.com/a.mp3"));
    assert!(is_network_media("https://example.com/a.mp3"));
    assert!(is_network_media("ytdl://abc"));
    assert!(!is_network_media("/music/a.mp3"));
    assert!(!is_network_media("relative/a.mp3"));
    assert!(!is_network_media("file:///music/a.mp3"));
}

#[test]
fn a_media_change_clears_the_previous_session() {
    let settings = settings();
    let mut visualizer = Visualizer::new(&settings);
    visualizer.update(
        input(Some(media("https://example.com/a.mp3", false))),
        &settings,
    );
    assert_eq!(visualizer.state, State::Fallback);
    // A real video takes the area back.
    visualizer.update(input(Some(media("/media/movie.mkv", true))), &settings);
    assert_eq!(visualizer.state, State::Disabled);
}

#[test]
fn shutdown_returns_to_disabled() {
    let settings = settings();
    let mut visualizer = Visualizer::new(&settings);
    visualizer.update(
        input(Some(media("https://example.com/a.mp3", false))),
        &settings,
    );
    visualizer.shutdown();
    assert_eq!(visualizer.state, State::Disabled);
    assert!(!visualizer.active());
}

#[test]
fn the_repaint_budget_stops_at_the_cap() {
    let mut budget = RepaintBudget::default();
    let now = Instant::now();
    // The first frame always asks for a repaint...
    assert!(budget.request(now, 30).is_some());
    // ...then the rate is at the cap: nothing more at the same instant.
    assert_eq!(budget.request(now, 30), None);
    // A new second opens a new budget.
    assert!(budget.request(now + FPS_WINDOW, 30).is_some());
}

#[test]
fn the_repaint_budget_does_not_add_frames_at_the_natural_rate() {
    // 60 natural frames per second already exceed a 30 fps cap: the
    // visualizer must not add its own.
    let mut budget = RepaintBudget::default();
    let now = Instant::now();
    let requested = (0..60u32)
        .filter(|step| {
            budget
                .request(now + Duration::from_millis(u64::from(*step) * 16), 30)
                .is_some()
        })
        .count();
    assert!(requested <= 2, "requested {requested}");
}

#[test]
fn the_repaint_budget_fills_a_slow_natural_rate() {
    // 15 natural frames per second under a 30 fps cap: every frame may
    // request the next one to reach the cap.
    let mut budget = RepaintBudget::default();
    let now = Instant::now();
    for step in 0..15u32 {
        assert!(
            budget
                .request(now + Duration::from_millis(u64::from(step) * 66), 30)
                .is_some(),
            "step {step}"
        );
    }
}

#[test]
fn unlimited_fps_always_requests() {
    let mut budget = RepaintBudget::default();
    let now = Instant::now();
    for _ in 0..1000 {
        assert_eq!(budget.request(now, 0), Some(Duration::ZERO));
    }
}

#[test]
fn reset_reopens_the_budget() {
    let mut budget = RepaintBudget::default();
    let now = Instant::now();
    assert!(budget.request(now, 30).is_some());
    assert_eq!(budget.request(now, 30), None);
    budget.reset();
    assert!(budget.request(now, 30).is_some());
}

/// End-to-end probe: a generated audio file flows FFmpeg -> analyzer ->
/// timeline -> bars. Spawns FFmpeg, so it is ignored by default.
#[test]
#[ignore = "spawns FFmpeg on a generated file; run with --ignored"]
fn an_audio_only_file_feeds_the_bars() {
    let path = std::env::temp_dir().join(format!(
        "vidcraft-visualizer-probe-{}.wav",
        std::process::id()
    ));
    let status = std::process::Command::new(decoder::FFMPEG)
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=1000:duration=2",
            "-ac",
            "1",
            "-ar",
            "48000",
        ])
        .arg(&path)
        .status()
        .expect("ffmpeg must be installed for this probe");
    assert!(status.success());
    let path_text = path.to_str().expect("UTF-8 temp path").to_string();

    let settings = settings();
    let mut visualizer = Visualizer::new(&settings);
    let start = Instant::now();
    let mut reached_running = false;
    let mut loudest = 0.0f32;
    // Simulated seek: at mid-run the audio clock jumps backwards; the
    // pipeline must recover (Running again) within the 300 ms target.
    let mut pts_offset = 0.0;
    let mut seek_at: Option<f64> = None;
    let mut recovered_after: Option<f64> = None;
    for step in 0..200 {
        let elapsed = step as f64 * 0.016;
        if reached_running && seek_at.is_none() && elapsed >= 1.0 {
            seek_at = Some(elapsed);
            pts_offset = -0.8; // > DISCONTINUITY_S backwards
        }
        let pts = (elapsed + pts_offset).max(0.0);
        let mut frame = input(Some(media(&path_text, false)));
        frame.now = start + Duration::from_secs_f64(elapsed);
        frame.audio_pts = Some(pts);
        frame.position = pts;
        visualizer.update(frame, &settings);
        if visualizer.state == State::Running {
            reached_running = true;
            if let Some(seek_at) = seek_at {
                recovered_after.get_or_insert(elapsed - seek_at);
            }
        }
        loudest = loudest.max(visualizer.bars.levels().iter().copied().fold(0.0, f32::max));
        std::thread::sleep(Duration::from_millis(15));
    }
    visualizer.shutdown();
    let _ = std::fs::remove_file(&path);
    assert!(reached_running, "the pipeline never reached Running");
    assert!(loudest > 0.3, "the bars never moved (max {loudest})");
    let recovered = recovered_after.expect("the seek never recovered");
    assert!(
        recovered <= 0.300,
        "seek recovery took {recovered:.3} s (target <= 0.300 s)"
    );
}
