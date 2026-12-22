//! Tests for `src/subtitle`.
use super::languages::*;
use super::*;
use std::path::PathBuf;

fn track(id: i64, source: SubtitleSource, language: Option<&str>) -> SubtitleTrack {
    SubtitleTrack {
        id,
        source,
        codec: "subrip".to_string(),
        language: language.map(str::to_string),
        title: String::new(),
        path: match source {
            SubtitleSource::External => Some(PathBuf::from(format!("/media/movie.{id}.srt"))),
            SubtitleSource::Embedded => None,
        },
        is_default: false,
        is_forced: false,
        is_sdh: false,
    }
}

#[test]
fn language_lists_normalize() {
    assert_eq!(preferred_languages("vi, en; vie"), vec!["vi", "en"]);
    assert_eq!(canonical_language("VIE"), "vi");
    assert_eq!(canonical_language("en-US"), "en");
}

#[test]
fn mpv_option_mapping_uses_the_720p_reference() {
    assert_eq!(font_size_to_mpv(5.0), 38.0);
    assert_eq!(margin_to_mpv(5.0), 34);
    assert!((outline_to_mpv(3.0) - 2.0).abs() < 1e-9);
    assert_eq!(opacity_to_alpha(0), 0);
    assert_eq!(opacity_to_alpha(100), 255);
    // An 80 px control panel over a 360 px video needs 160 mpv units.
    assert_eq!(margin_offset_for_panel(80.0, 360.0), 160);
    assert_eq!(margin_offset_for_panel(80.0, 0.0), 0);
}

#[test]
fn colors_use_mpv_aarrggbb() {
    assert_eq!(parse_hex_rgb("#FFFFFF"), Some((255, 255, 255)));
    assert_eq!(parse_hex_rgb("00ff00"), Some((0, 255, 0)));
    assert_eq!(parse_hex_rgb("#FFF"), None);
    assert_eq!(mpv_color((255, 255, 255), 255), "#FFFFFFFF");
    assert_eq!(mpv_color((0, 0, 0), 0), "#00000000");
}

#[test]
fn saved_choice_round_trips() {
    assert_eq!(decode_choice("off"), (SavedChoice::Off, String::new()));
    assert_eq!(decode_choice("none"), (SavedChoice::None, String::new()));
    assert_eq!(
        decode_choice("external:/media/a.srt"),
        (SavedChoice::Track, "external:/media/a.srt".to_string())
    );
}

#[test]
fn selection_prefers_saved_then_language_then_default() {
    let tracks = vec![
        track(1, SubtitleSource::Embedded, Some("en")),
        track(2, SubtitleSource::External, Some("vi")),
        track(3, SubtitleSource::Embedded, Some("vi")),
    ];
    let preferred = vec!["vi".to_string()];
    {
        let saved = VideoSubtitleState::default();
        let input = SelectionInput {
            tracks: &tracks,
            preferred: &preferred,
            audio_language: Some("vi"),
            saved: &saved,
            sdh: false,
            video_stem: "movie",
        };
        // Rule 2: external Vietnamese wins over the embedded one.
        assert_eq!(select_track(&input).map(|t| t.id), Some(2));
    }
    {
        let saved = VideoSubtitleState {
            choice: SavedChoice::Track,
            track_key: tracks[0].key(),
            ..Default::default()
        };
        let input = SelectionInput {
            tracks: &tracks,
            preferred: &preferred,
            audio_language: Some("vi"),
            saved: &saved,
            sdh: false,
            video_stem: "movie",
        };
        // Rule 1: a saved track wins over the language rules.
        assert_eq!(select_track(&input).map(|t| t.id), Some(1));
    }
    {
        let saved = VideoSubtitleState {
            choice: SavedChoice::Off,
            ..Default::default()
        };
        let input = SelectionInput {
            tracks: &tracks,
            preferred: &preferred,
            audio_language: Some("vi"),
            saved: &saved,
            sdh: false,
            video_stem: "movie",
        };
        // Rule 1: a saved "Off" stays off.
        assert_eq!(select_track(&input).map(|t| t.id), None);
    }
}

#[test]
fn selection_falls_back_to_default_then_off() {
    let tracks = vec![track(1, SubtitleSource::Embedded, Some("en"))];
    let preferred = vec!["vi".to_string()];
    let saved = VideoSubtitleState::default();
    let input = SelectionInput {
        tracks: &tracks,
        preferred: &preferred,
        audio_language: None,
        saved: &saved,
        sdh: false,
        video_stem: "movie",
    };
    assert_eq!(select_track(&input).map(|t| t.id), None);
    let mut default_track = track(1, SubtitleSource::Embedded, Some("en"));
    default_track.is_default = true;
    let tracks = vec![default_track];
    let input = SelectionInput {
        tracks: &tracks,
        preferred: &preferred,
        audio_language: None,
        saved: &saved,
        sdh: false,
        video_stem: "movie",
    };
    assert_eq!(select_track(&input).map(|t| t.id), Some(1));
}

#[test]
fn sdh_tracks_are_skipped_unless_enabled() {
    let mut track = track(1, SubtitleSource::External, Some("vi"));
    track.is_sdh = true;
    let tracks = [track];
    let saved = VideoSubtitleState::default();
    let mut input = SelectionInput {
        tracks: &tracks,
        preferred: &["vi".to_string()],
        audio_language: None,
        saved: &saved,
        sdh: false,
        video_stem: "movie",
    };
    assert_eq!(select_track(&input).map(|t| t.id), None);
    input.sdh = true;
    assert_eq!(select_track(&input).map(|t| t.id), Some(1));
}

#[test]
fn file_name_language_and_flags_are_parsed() {
    let path = Path::new("/media/movie.vi.forced.srt");
    assert_eq!(language_from_filename(path), Some("vi".to_string()));
    assert_eq!(flags_from_filename(path), (true, false));
    let path = Path::new("/media/movie.en.sdh.srt");
    assert_eq!(language_from_filename(path), Some("en".to_string()));
    assert_eq!(flags_from_filename(path), (false, true));
    assert_eq!(language_from_filename(Path::new("/media/movie.srt")), None);
}

#[test]
fn video_key_is_content_based_and_name_independent() {
    let dir = std::env::temp_dir().join(format!("vidcraft-subtest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.mkv");
    let b = dir.join("renamed.mkv");
    std::fs::write(&a, vec![7u8; 1024]).unwrap();
    std::fs::copy(&a, &b).unwrap();
    assert_eq!(VideoKey::for_path(&a), VideoKey::for_path(&b));
    std::fs::write(&a, vec![8u8; 1024]).unwrap();
    assert_ne!(VideoKey::for_path(&a), VideoKey::for_path(&b));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn encoding_detection_prefers_bom_then_utf8_then_fallback() {
    let dir = std::env::temp_dir().join(format!("vidcraft-enc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let utf8 = dir.join("a.srt");
    std::fs::write(&utf8, "xin chào").unwrap();
    assert_eq!(detect_encoding(&utf8, "windows-1258"), "utf-8");
    let utf16 = dir.join("b.srt");
    std::fs::write(&utf16, [0xFF, 0xFE, b'a', 0]).unwrap();
    assert_eq!(detect_encoding(&utf16, "windows-1258"), "utf-16le");
    let legacy = dir.join("c.srt");
    std::fs::write(&legacy, [0xC0, 0xD7]).unwrap();
    assert_eq!(detect_encoding(&legacy, "windows-1258"), "windows-1258");
    let _ = std::fs::remove_dir_all(&dir);
}
