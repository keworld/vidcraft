//! Tests for `src/player/media.rs`.
use super::*;

#[test]
fn album_art_is_not_a_video() {
    assert!(track_is_video("video", false));
    assert!(!track_is_video("video", true));
    assert!(!track_is_video("audio", false));
    assert!(!track_is_video("sub", false));
}

#[test]
fn ff_index_normalization() {
    assert_eq!(normalize_ff_index(0), Some(0));
    assert_eq!(normalize_ff_index(3), Some(3));
    assert_eq!(normalize_ff_index(-1), None);
}

#[test]
fn audio_pts_normalization() {
    assert_eq!(normalize_audio_pts(0.0), Some(0.0));
    assert_eq!(normalize_audio_pts(12.5), Some(12.5));
    assert_eq!(normalize_audio_pts(-0.1), None);
    assert_eq!(normalize_audio_pts(f64::NAN), None);
    assert_eq!(normalize_audio_pts(f64::INFINITY), None);
}

#[test]
fn media_info_defaults_to_no_media() {
    let info = MediaInfo::default();
    assert!(!info.has_video);
    assert_eq!(info.audio_ff_index, None);
    assert_eq!(info.external_audio, None);
}
