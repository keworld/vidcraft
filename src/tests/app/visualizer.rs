//! Tests for `src/app/visualizer.rs`.
use super::*;

fn item(path: &str) -> PlaylistItem {
    PlaylistItem {
        path: path.to_string(),
        ..PlaylistItem::default()
    }
}

#[test]
fn no_current_item_means_no_media() {
    assert_eq!(media_input(&MediaInfo::default(), None), None);
}

#[test]
fn maps_the_selected_stream() {
    let info = MediaInfo {
        audio_ff_index: Some(2),
        ..MediaInfo::default()
    };
    let media = media_input(&info, Some(&item("/music/song.m4a"))).unwrap();
    assert_eq!(media.stream, Some(2));
    assert_eq!(media.external, None);
    assert!(!media.has_video);
}

#[test]
fn a_negative_ff_index_is_no_stream() {
    let info = MediaInfo {
        audio_ff_index: Some(-1),
        ..MediaInfo::default()
    };
    let media = media_input(&info, Some(&item("/music/song.m4a"))).unwrap();
    assert_eq!(media.stream, None);
}

#[test]
fn mpv_external_audio_wins_over_the_playlist_url() {
    let info = MediaInfo {
        external_audio: Some("/audio/mpv-external.m4a".to_string()),
        ..MediaInfo::default()
    };
    let mut entry = item("/video/movie.mkv");
    entry.audio_url = "/audio/playlist-url.m4a".to_string();
    let media = media_input(&info, Some(&entry)).unwrap();
    assert_eq!(media.external.as_deref(), Some("/audio/mpv-external.m4a"));
}

#[test]
fn the_playlist_audio_url_is_the_fallback() {
    let mut entry = item("/video/movie.mkv");
    entry.audio_url = "/audio/playlist-url.m4a".to_string();
    let media = media_input(&MediaInfo::default(), Some(&entry)).unwrap();
    assert_eq!(media.external.as_deref(), Some("/audio/playlist-url.m4a"));
    let media = media_input(&MediaInfo::default(), Some(&item("/music/a.mp3"))).unwrap();
    assert_eq!(media.external, None);
}

#[test]
fn a_real_video_is_forwarded() {
    let info = MediaInfo {
        has_video: true,
        ..MediaInfo::default()
    };
    let media = media_input(&info, Some(&item("/media/movie.mkv"))).unwrap();
    assert!(media.has_video);
    assert_eq!(media.path, "/media/movie.mkv");
}

#[test]
fn the_track_list_is_refreshed_on_load_and_on_a_timer() {
    let now = Instant::now();
    // Nothing cached yet.
    assert!(needs_refresh(0, u64::MAX, None, now));
    // Fresh cache: no read.
    let at = now;
    assert!(!needs_refresh(3, 3, Some(at), now));
    // A new file always re-reads.
    assert!(needs_refresh(4, 3, Some(at), now));
    // Track changes come with a periodic refresh.
    assert!(!needs_refresh(
        3,
        3,
        Some(at),
        now + MEDIA_INFO_REFRESH - std::time::Duration::from_millis(1)
    ));
    assert!(needs_refresh(3, 3, Some(at), now + MEDIA_INFO_REFRESH));
}
