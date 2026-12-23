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

#[test]
fn a_probe_is_polled_without_blocking() {
    let (tx, rx) = std::sync::mpsc::channel();
    let probe = PendingProbe {
        path: "/media/some-video.mkv".to_string(),
        rx,
    };
    // Nothing sent yet: the probe is still running, not an answer.
    assert_eq!(probe.poll(), None);
    tx.send(Some(30.0)).unwrap();
    assert_eq!(probe.poll(), Some(Some(30.0)));
    // A thread that died without answering counts as "unknown fps".
    drop(tx);
    assert_eq!(probe.poll(), Some(None));
}
