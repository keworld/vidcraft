//! Tests for `src/storyboard/cache`.
use super::*;
use std::path::{Path, PathBuf};

fn temp_db(name: &str) -> PathBuf {
    // A private subdirectory: never chmod the shared temp dir itself.
    let dir = std::env::temp_dir().join(format!(
        "vidcraft-storyboard-cache-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("storyboard.db")
}

fn cleanup(path: &Path) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

fn layout(slot_count: usize) -> Layout {
    Layout {
        duration_ms: 1000,
        slot_count,
        fps: 10,
    }
}

fn frame(fill: u8) -> Frame {
    Frame {
        data: vec![0xff, 0xd8, fill, fill, 0xff, 0xd9],
    }
}

fn meta(keyframes: Vec<u64>, complete: bool, scanned_to: u64) -> StoredMeta {
    StoredMeta {
        keyframes,
        keyframes_complete: complete,
        keyframes_scanned_to_ms: scanned_to,
    }
}

#[test]
fn roundtrip_stores_keyframes_and_meta() {
    let path = temp_db("roundtrip");
    let mut cache = StoryboardCache::open(&path, DEFAULT_BUDGET_BYTES).unwrap();
    let layout = layout(10);
    let kf0 = frame(1);
    let kf1 = frame(2);
    cache
        .checkpoint(
            "0123456789abcdef",
            layout,
            (64, 36),
            &[(5_000, &kf1), (0, &kf0)],
            &meta(vec![0, 5_000], false, 5_000),
        )
        .unwrap();
    let loaded = cache.load("0123456789abcdef", layout).expect("cached");
    assert_eq!(loaded.thumb, (64, 36));
    assert_eq!(loaded.meta, meta(vec![0, 5_000], false, 5_000));
    assert_eq!(loaded.keyframes.len(), 2);
    assert_eq!(loaded.keyframes[0].0, 0);
    assert_eq!(loaded.keyframes[1].0, 5_000);
    assert_eq!(loaded.keyframes[0].1, kf0);
    cleanup(&path);
}

#[test]
fn checkpoint_accumulates_for_resume() {
    let path = temp_db("resume");
    let mut cache = StoryboardCache::open(&path, DEFAULT_BUDGET_BYTES).unwrap();
    let layout = layout(10);
    let a = frame(1);
    let b = frame(2);
    cache
        .checkpoint(
            "0123456789abcdef",
            layout,
            (64, 36),
            &[(0, &a)],
            &meta(vec![0], false, 0),
        )
        .unwrap();
    cache
        .checkpoint(
            "0123456789abcdef",
            layout,
            (64, 36),
            &[(5_000, &b)],
            &meta(vec![0, 5_000], true, 10_000),
        )
        .unwrap();
    let loaded = cache.load("0123456789abcdef", layout).expect("cached");
    assert_eq!(loaded.keyframes.len(), 2);
    assert!(loaded.meta.keyframes_complete);
    assert_eq!(loaded.meta.keyframes_scanned_to_ms, 10_000);
    cleanup(&path);
}

#[test]
fn layout_mismatch_and_legacy_entries_are_stale() {
    let path = temp_db("stale");
    let mut cache = StoryboardCache::open(&path, DEFAULT_BUDGET_BYTES).unwrap();
    let layout = layout(10);
    let a = frame(1);
    cache
        .checkpoint(
            "0123456789abcdef",
            layout,
            (64, 36),
            &[(0, &a)],
            &meta(vec![0], true, 1000),
        )
        .unwrap();
    // Different layout: the entry is removed, never mixed.
    assert!(cache
        .load("0123456789abcdef", Layout { fps: 5, ..layout })
        .is_none());
    assert!(cache.load("0123456789abcdef", layout).is_none());
    cleanup(&path);
}

#[test]
fn corrupt_keyframe_entries_are_rejected() {
    let path = temp_db("corrupt");
    let mut cache = StoryboardCache::open(&path, DEFAULT_BUDGET_BYTES).unwrap();
    let layout = layout(10);
    let a = frame(1);
    cache
        .checkpoint(
            "0123456789abcdef",
            layout,
            (64, 36),
            &[(0, &a)],
            &meta(vec![0], true, 1000),
        )
        .unwrap();
    // Break the JPEG marker directly in the DB.
    cache
        .conn
        .execute(
            "UPDATE storyboard_keyframes SET jpeg = x'00' WHERE key = ?1",
            ["0123456789abcdef"],
        )
        .unwrap();
    assert!(cache.load("0123456789abcdef", layout).is_none());
    cleanup(&path);
}

#[test]
fn oldest_storyboard_is_evicted_over_the_budget() {
    let path = temp_db("evict");
    let small_budget = 8; // room for one 6-byte frame, not two
    let mut cache = StoryboardCache::open(&path, small_budget).unwrap();
    let layout = layout(10);
    let a = frame(1);
    cache
        .checkpoint(
            "aaaaaaaaaaaaaaaa",
            layout,
            (64, 36),
            &[(0, &a)],
            &meta(vec![0], true, 1000),
        )
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    cache
        .checkpoint(
            "bbbbbbbbbbbbbbbb",
            layout,
            (64, 36),
            &[(0, &a)],
            &meta(vec![0], true, 1000),
        )
        .unwrap();
    assert!(cache.load("bbbbbbbbbbbbbbbb", layout).is_some());
    assert!(
        cache.load("aaaaaaaaaaaaaaaa", layout).is_none(),
        "oldest evicted"
    );
    cleanup(&path);
}

#[test]
fn pinned_storyboard_is_never_evicted() {
    let path = temp_db("pin");
    // Room for one 6-byte frame only.
    let mut cache = StoryboardCache::open(&path, 8).unwrap();
    let layout = layout(10);
    let a = frame(1);
    cache
        .checkpoint(
            "aaaaaaaaaaaaaaaa",
            layout,
            (64, 36),
            &[(0, &a)],
            &meta(vec![0], true, 1000),
        )
        .unwrap();
    cache.pin("aaaaaaaaaaaaaaaa");
    assert!(cache.is_pinned("aaaaaaaaaaaaaaaa"));
    std::thread::sleep(std::time::Duration::from_millis(5));
    let b = frame(2);
    cache
        .checkpoint(
            "bbbbbbbbbbbbbbbb",
            layout,
            (64, 36),
            &[(0, &b)],
            &meta(vec![0], true, 1000),
        )
        .unwrap();
    // The pinned (oldest) entry survives; the new one is the only victim.
    assert!(
        cache.load("aaaaaaaaaaaaaaaa", layout).is_some(),
        "pinned entry must survive"
    );
    assert!(cache.load("bbbbbbbbbbbbbbbb", layout).is_none());
    // Once unpinned it is evictable again.
    cache.unpin("aaaaaaaaaaaaaaaa");
    assert!(!cache.is_pinned("aaaaaaaaaaaaaaaa"));
    let c = frame(3);
    cache
        .checkpoint(
            "cccccccccccccccc",
            layout,
            (64, 36),
            &[(0, &c)],
            &meta(vec![0], true, 1000),
        )
        .unwrap();
    assert!(
        cache.load("aaaaaaaaaaaaaaaa", layout).is_none(),
        "unpinned oldest is evicted"
    );
    cleanup(&path);
}

#[test]
fn invalid_keys_are_rejected() {
    let path = temp_db("keys");
    let mut cache = StoryboardCache::open(&path, DEFAULT_BUDGET_BYTES).unwrap();
    let a = frame(1);
    assert!(cache
        .checkpoint(
            "../etc/passwd",
            layout(10),
            (64, 36),
            &[(0, &a)],
            &meta(vec![0], true, 0)
        )
        .is_err());
    assert!(cache.load("not-a-key", layout(10)).is_none());
    cleanup(&path);
}

impl StoryboardCache {
    /// Open (creating if needed) a cache at `path` with a byte budget.
    pub(crate) fn open(path: &Path, budget_bytes: i64) -> Result<Self, String> {
        let conn = crate::cache::open(path)?;
        Ok(Self { conn, budget_bytes })
    }

    /// Whether `key` is currently pinned (diagnostics/tests).
    pub(crate) fn is_pinned(&self, key: &str) -> bool {
        self.conn
            .query_row(
                "SELECT 1 FROM storyboard_pins WHERE key = ?1",
                [key],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .ok()
            .flatten()
            .is_some()
    }
}
