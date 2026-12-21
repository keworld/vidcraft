//! Tests for `src/file_id`.
use super::*;
use std::path::PathBuf;

fn path(name: &str) -> PathBuf {
    std::env::temp_dir().join(name)
}

#[test]
fn key_is_stable_path_specific_and_hex() {
    let a = path("file-id-a.mkv");
    let b = path("file-id-b.mkv");
    assert_eq!(key_for(&a), key_for(&a));
    assert_ne!(key_for(&a), key_for(&b));
    assert_eq!(key_for(&a).len(), 16);
    assert!(key_for(&a).chars().all(|c| c.is_ascii_hexdigit()));
}
