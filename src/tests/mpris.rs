//! Tests for `src/mpris`.
use super::*;

#[test]
fn mpris_maps_playback_states() {
    assert_eq!(playback_status(Playback::Playing), PlaybackStatus::Playing);
    assert_eq!(playback_status(Playback::Paused), PlaybackStatus::Paused);
    assert_eq!(playback_status(Playback::Stopped), PlaybackStatus::Stopped);
}

#[test]
fn mpris_maps_loop_modes() {
    assert_eq!(loop_status(Loop::None), MprisLoop::None);
    assert_eq!(loop_status(Loop::Track), MprisLoop::Track);
    assert_eq!(loop_status(Loop::Playlist), MprisLoop::Playlist);
}

#[test]
fn mpris_time_is_microseconds_and_saturates() {
    assert_eq!(time(1.5).as_micros(), 1_500_000);
    assert_eq!(time(-2.25).as_micros(), -2_250_000);
    assert_eq!(time(f64::MAX).as_micros(), i64::MAX);
    assert_eq!(micros_to_secs(Time::from_micros(2_500_000)), 2.5);
}

/// Manual probe: the server really registers on the session bus, publishes
/// properties and receives commands. Run:
/// cargo test --release probe_mpris_registers -- --ignored --nocapture
#[test]
#[ignore = "manual probe: needs a running D-Bus session and busctl"]
fn probe_mpris_registers_on_the_session_bus() {
    let busctl = |args: &[&str]| -> String {
        let out = std::process::Command::new("busctl")
            .args(["--user"])
            .args(args)
            .output()
            .expect("busctl");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let mut mpris = Mpris::start().expect("thread");
    std::thread::sleep(std::time::Duration::from_millis(800));
    let listed = busctl(&["list", "--no-pager"]);
    assert!(
        listed.contains("org.mpris.MediaPlayer2.vidcraft"),
        "bus name not registered"
    );
    let art_path = std::env::temp_dir().join(format!("vidcraft-probe-art-{}.jpg", std::process::id()));
    std::process::Command::new("ffmpeg")
        .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc=size=32x18:duration=1", "-frames:v", "1"])
        .arg(&art_path)
        .status()
        .expect("ffmpeg");
    let art = std::fs::read(&art_path).expect("art");
    let _ = std::fs::remove_file(&art_path);
    mpris.publish(NowPlaying {
        title: "Probe title".to_string(),
        track_id: "/org/vidcraft/track/1".to_string(),
        playback: Playback::Playing,
        length: Some(42.0),
        volume: 0.5,
        loop_status: Loop::Playlist,
        shuffle: true,
    }, Some(art));
    mpris.position(12.0);
    std::thread::sleep(std::time::Duration::from_millis(400));
    let status = busctl(&[
        "get-property",
        "org.mpris.MediaPlayer2.vidcraft",
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2.Player",
        "PlaybackStatus",
    ]);
    assert!(status.contains("Playing"), "status = {status}");
    let metadata = busctl(&[
        "get-property",
        "org.mpris.MediaPlayer2.vidcraft",
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2.Player",
        "Metadata",
    ]);
    assert!(metadata.contains("Probe title"), "metadata = {metadata}");
    assert!(metadata.contains("artUrl"), "artwork missing: {metadata}");
    assert!(metadata.contains("mpris:trackid"), "track id missing: {metadata}");
    // A desktop control sends PlayPause: it must reach the UI as a command.
    busctl(&[
        "call",
        "org.mpris.MediaPlayer2.vidcraft",
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2.Player",
        "PlayPause",
    ]);
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert_eq!(mpris.drain(), vec![Command::PlayPause]);
    // Seeking from the desktop slider: SetPosition(trackid, position in us).
    busctl(&[
        "call",
        "org.mpris.MediaPlayer2.vidcraft",
        "/org/mpris/MediaPlayer2",
        "org.mpris.MediaPlayer2.Player",
        "SetPosition",
        "ox",
        "/org/vidcraft/track/1",
        "5000000",
    ]);
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert_eq!(mpris.drain(), vec![Command::SetPosition(5.0)]);
}

#[test]
fn artwork_is_letterboxed_into_a_square() {
    // 2x1 red, green -> 2x2: the row is kept, the second row is black.
    let (side, rgba) = letterbox(2, 1, &[255, 0, 0, 0, 255, 0]);
    assert_eq!(side, 2);
    assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
    assert_eq!(&rgba[4..8], &[0, 255, 0, 255]);
    assert_eq!(&rgba[8..12], &[0, 0, 0, 255]);
}

/// Dropping the Mpris handle removes the artwork file of the current track
/// (the file is normally removed on track change; this covers app exit).
#[test]
fn dropping_mpris_removes_the_artwork_file() {
    let (updates, _updates_rx) = async_channel::unbounded();
    let (_commands_tx, commands) = std::sync::mpsc::channel();
    let mut mpris = Mpris {
        updates,
        commands,
        published: None,
        position: f64::NEG_INFINITY,
        art_url: None,
        last_art_attempt: None,
        art_serial: 0,
    };
    let path = std::env::temp_dir().join(format!("vidcraft-test-art-{}", std::process::id()));
    std::fs::write(&path, b"png").expect("create artwork file");
    mpris.art_url = Some(format!("file://{}", path.display()));
    drop(mpris);
    assert!(!path.exists(), "artwork file must be removed when Mpris drops");
}

#[test]
fn cleanup_stale_art_removes_dead_pid_files_only() {
    let dir = std::env::temp_dir().join(format!(
        "vidcraft-art-cleanup-test-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create dir");
    // A leftover from a dead pid (very unlikely to be running).
    let stale = dir.join("vidcraft-art-999999999-1.png");
    // A file owned by the current process must not be touched by stale sweep.
    let own = dir.join(format!("vidcraft-art-{}-1.png", std::process::id()));
    // A file owned by a live pid (init, pid 1, exists on Linux) must be kept.
    let live = dir.join("vidcraft-art-1-1.png");
    // Unrelated file must be kept.
    let other = dir.join("not-vidcraft-art.txt");
    std::fs::write(&stale, b"x").unwrap();
    std::fs::write(&own, b"x").unwrap();
    std::fs::write(&live, b"x").unwrap();
    std::fs::write(&other, b"x").unwrap();

    cleanup_stale_art_in(&dir, std::process::id());

    assert!(!stale.exists(), "stale dead-pid artwork must be removed");
    assert!(own.exists(), "current process artwork must be kept by sweep");
    assert!(live.exists(), "live other-process artwork must be kept");
    assert!(other.exists(), "unrelated file must be kept");
    let _ = std::fs::remove_dir_all(&dir);
}
