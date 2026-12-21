//! Tests for `src/library/media_types`.
use super::*;

#[test]
fn supported_extensions_match_case_insensitively() {
    assert!(is_supported_file("movie.mkv"));
    assert!(is_supported_file("song.MP3"));
    assert!(is_supported_file("/media/clip.WebM"));
    assert!(!is_supported_file("notes.txt"));
    assert!(!is_supported_file("no-extension"));
    assert!(!is_supported_file("archive.mkv.zip"));
}

#[test]
fn extension_list_has_no_duplicates() {
    let mut sorted = EXTENSIONS.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), EXTENSIONS.len());
}
