//! Tests for `src/app/storyboard.rs`.
use super::*;
use std::path::Path;

#[test]
fn storyboard_is_reused_only_for_the_same_media() {
    let key = crate::file_id::key_for(Path::new("/media/some-video.mkv"));
    // Replay of the same file keeps the decoded storyboard.
    assert!(storyboard_reusable(
        Some(&key),
        Some("/media/some-video.mkv")
    ));
    // A different file, no storyboard, or no media never reuses it.
    assert!(!storyboard_reusable(Some(&key), Some("/media/other.mkv")));
    assert!(!storyboard_reusable(None, Some("/media/some-video.mkv")));
    assert!(!storyboard_reusable(Some(&key), None));
}
