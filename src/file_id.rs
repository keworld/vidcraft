//! Stable identity of a media file, shared by per-file caches (resume
//! positions, seek-bar thumbnails).
//!
//! The key hashes path, size and modification time, so a changed file never
//! reuses stale cached data.

use std::path::Path;
use std::time::UNIX_EPOCH;

/// 64-bit FNV-1a key of a file, as 16 hex digits.
pub fn key_for(path: &Path) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(path.to_string_lossy().as_bytes());
    if let Ok(metadata) = std::fs::metadata(path) {
        feed(&metadata.len().to_le_bytes());
        if let Ok(modified) = metadata.modified() {
            if let Ok(since_epoch) = modified.duration_since(UNIX_EPOCH) {
                feed(&since_epoch.as_secs().to_le_bytes());
            }
        }
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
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
}
