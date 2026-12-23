//! Tests for `src/player/mod`.
use super::core::normalize_position;
use super::*;
use crate::player::mpv::{mpv_event, mpv_event_end_file, MPV_END_FILE_REASON_EOF};
use std::time::Duration;

#[test]
fn build_load_args_without_audio() {
    assert_eq!(
        commands::build_load_args("a.mp4", ""),
        vec!["loadfile", "a.mp4", "replace"]
    );
}

#[test]
fn build_load_args_with_audio() {
    assert_eq!(
        commands::build_load_args("v.mp4", "http://x/a.m4a"),
        vec![
            "loadfile",
            "v.mp4",
            "replace",
            "-1",
            "audio-file=http://x/a.m4a",
        ]
    );
}

#[test]
fn play_pause_toggle_targets_the_opposite_state() {
    // Regression: playing must pause and paused must play.
    assert!(commands::should_pause(0));
    assert!(!commands::should_pause(1));
}

#[test]
fn playback_restart_clears_the_seek_in_flight_flag() {
    let mut player = Player::new();
    player.seeking = true;
    player.handle_event(mpv::mpv_event {
        event_id: mpv::MPV_EVENT_PLAYBACK_RESTART,
        error: 0,
        reply_userdata: 0,
        data: std::ptr::null_mut(),
    });
    assert!(!player.is_seeking());
}

/// Manual probe: does a seek while paused report `PLAYBACK_RESTART`, and
/// does `time-pos` reach the target before that? Needs real mpv + a file.
#[test]
#[ignore = "manual probe: needs PV_THUMB_PROBE=<media file>"]
fn probe_seek_completion_signal() {
    let path = std::env::var("PV_THUMB_PROBE").expect("set PV_THUMB_PROBE");
    let mut player = Player::new();
    player.initialize(true).expect("headless init");
    player.load(&path, "").expect("load");
    let deadline = Instant::now() + Duration::from_secs(10);
    while player.duration() <= 0.0 && Instant::now() < deadline {
        player.process_events();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(player.duration() > 0.0, "file must load");
    // The scrub path pauses before seeking.
    player.pause().expect("pause");
    player.process_events();
    player.seek_absolute(20.0, false).expect("seek");
    let started = Instant::now();
    let (mut pos_at, mut restart_at) = (None, None);
    while started.elapsed() < Duration::from_secs(5) {
        player.process_events();
        player.refresh_position();
        if pos_at.is_none() && (player.position() - 20.0).abs() <= 0.05 {
            pos_at = Some(started.elapsed());
        }
        if !player.is_seeking() {
            restart_at = Some(started.elapsed());
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    eprintln!("paused seek: time-pos hit target at {pos_at:?}, playback restart at {restart_at:?}");
    assert!(restart_at.is_some(), "mpv must report playback restart");
}

/// Manual probe: how long mpv takes to actually resume after pause.
#[test]
#[ignore = "manual probe: needs PV_THUMB_PROBE=<media file>"]
fn probe_resume_latency_after_pause() {
    let path = std::env::var("PV_THUMB_PROBE").expect("set PV_THUMB_PROBE");
    let mut player = Player::new();
    player.initialize(true).expect("headless init");
    player.load(&path, "").expect("load");
    let deadline = Instant::now() + Duration::from_secs(10);
    while player.duration() <= 0.0 && Instant::now() < deadline {
        player.process_events();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(player.duration() > 0.0, "file must load");
    std::thread::sleep(Duration::from_millis(500));
    player.pause().expect("pause");
    std::thread::sleep(Duration::from_millis(300));
    player.process_events();
    player.refresh_position();
    let before = player.position();
    let started = Instant::now();
    player.play().expect("play");
    let mut resumed_at = None;
    while started.elapsed() < Duration::from_secs(2) {
        player.process_events();
        player.refresh_position();
        if player.position() > before + 0.02 {
            resumed_at = Some(started.elapsed());
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    eprintln!("unpause: position advanced 20 ms after {resumed_at:?} (paused at {before})");
    assert!(resumed_at.is_some(), "playback must resume");
}

#[test]
fn player_initializes_headless() {
    let mut player = Player::new();
    assert!(player.initialize(true).is_ok());
    assert!(player.is_initialized());
}

#[test]
fn new_player_is_idle() {
    let player = Player::new();
    assert!(!player.is_initialized());
    assert_eq!(player.state(), PlaybackStateT::Idle);
    assert!(player.idle_active());
    assert_eq!(player.volume(), 100);
    assert_eq!(player.speed(), 1.0);
}

#[test]
fn position_is_normalized_for_display() {
    assert_eq!(normalize_position(12.5), 12.5);
    assert_eq!(normalize_position(0.0), 0.0);
    // A timestamp that does not start at 0 is never made negative, and an
    // already-normalized 0 stays 0 (nothing is subtracted).
    assert_eq!(normalize_position(-1.0), 0.0);
    assert_eq!(normalize_position(f64::NAN), 0.0);
    assert_eq!(normalize_position(f64::INFINITY), 0.0);
}

#[test]
fn end_of_file_puts_the_position_at_the_end() {
    let mut player = Player::new();
    player.initialize(true).unwrap();
    player.duration = 120.0;
    player.position = 119.4;
    let mut end = mpv_event_end_file {
        reason: MPV_END_FILE_REASON_EOF,
        error: 0,
        playlist_entry_id: 0,
        playlist_insert_id: 0,
        playlist_insert_num_entries: 0,
    };
    let event = mpv_event {
        event_id: MPV_EVENT_END_FILE,
        error: 0,
        reply_userdata: 0,
        data: std::ptr::addr_of_mut!(end) as *mut c_void,
    };
    player.handle_event(event);
    assert_eq!(player.position(), 120.0);
    assert!(player.idle_active());
}

impl Player {
    fn is_initialized(&self) -> bool {
        self.initialized
    }

    fn refresh_position(&mut self) {
        if self.handle.is_null() || !self.initialized {
            return;
        }
        let mut value = 0.0;
        if super::mpv::get_property_double(self.handle, "time-pos", &mut value) >= 0 {
            self.position = normalize_position(value);
        }
    }
}

/// Manual probe: where the UI thread blocks on a file switch.
/// Run: cargo test --release probe_file_switch_blocking -- --ignored --nocapture
#[test]
#[ignore = "manual probe: needs /tmp/opencode/vc media"]
fn probe_file_switch_blocking() {
    let path = "/tmp/opencode/vc/gop20_40s.mp4";
    if !std::path::Path::new(path).exists() {
        eprintln!("skipping: missing probe media {path}");
        return;
    }
    let mut player = Player::new();
    player.initialize(true).expect("headless init");
    player.load(path, "").expect("load");
    let deadline = Instant::now() + Duration::from_secs(15);
    while player.duration() <= 0.0 && Instant::now() < deadline {
        player.process_events();
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(500));
    player.process_events();
    // Switch files exactly like the playlist does (load + pause).
    player.load(path, "").expect("load");
    let _ = player.pause();
    let started = Instant::now();
    let mut events = 0;
    let mut worst = Duration::ZERO;
    while started.elapsed() < Duration::from_secs(5) {
        let measured = Instant::now();
        let event = mpv::wait_event(player.handle, 0.0);
        let wait = measured.elapsed();
        let Some(event) = event else {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        };
        let measured = Instant::now();
        player.handle_event(event);
        let handle = measured.elapsed();
        events += 1;
        worst = worst.max(wait + handle);
        if wait + handle > Duration::from_millis(5) {
            eprintln!(
                "PROBE event_id={} wait={wait:?} handle={handle:?}",
                event.event_id
            );
        }
    }
    eprintln!("PROBE events={events} worst={worst:?}");
}
