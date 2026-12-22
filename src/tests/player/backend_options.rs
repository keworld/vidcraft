//! Tests for `src/player/backend_options`.
use super::*;

#[test]
fn default_options_match_source() {
    assert_eq!(
        default_options(),
        vec![
            ("config", "yes"),
            ("vo", "libmpv"),
            ("osc", "no"),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            ("osd-level", "0"),
            ("ytdl", "no"),
            ("audio-display", "no"),
            ("video-sync", "audio"),
            ("video-timing-offset", "0"),
        ]
    );
}

#[test]
fn headless_overrides_vo_and_adds_ao_null() {
    let options = options_for(true);
    assert!(options.contains(&("vo", "null")));
    assert!(options.contains(&("ao", "null")));
    assert!(!options.contains(&("vo", "libmpv")));
    // The other defaults are preserved.
    assert!(options.contains(&("config", "yes")));
    assert!(options.contains(&("video-sync", "audio")));
}

#[test]
fn non_headless_keeps_libmpv_vo() {
    let options = options_for(false);
    assert!(options.contains(&("vo", "libmpv")));
    assert!(!options.contains(&("ao", "null")));
}
