//! Tests for `src/app/playlist.rs`.
use super::*;

#[test]
fn the_playlist_width_is_persisted_after_the_drag() {
    let start = Instant::now();
    assert_eq!(settled_width(start, Some(start), 300.0), None);
    assert_eq!(
        settled_width(start + Duration::from_millis(600), Some(start), 300.0),
        Some(300.0)
    );
    assert_eq!(settled_width(start, None, 300.0), None);
}
