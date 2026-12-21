//! Persistent storyboard cache: the keyframe grid of a media, so reopening a
//! video does not scan its I-frames again.
//!
//! It uses the unified VidCraft cache database (`$XDG_CACHE_HOME/VidCraft/
//! cache.db`, see [`crate::cache`]) with its own tables. Stored JPEG bytes are
//! capped at [`DEFAULT_BUDGET_BYTES`] (2 GiB); the least recently used
//! storyboard is evicted first.
//!
//! Everything read back is untrusted input: the layout must match the
//! request, PTS values are validated, JPEG markers are checked, and frame
//! lengths are capped before anything is read into memory.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};

use super::generator::Frame;
use super::map::Layout;

/// User decision (2026-12-17): 2 GiB of stored storyboards, oldest evicted
/// first.
pub const DEFAULT_BUDGET_BYTES: i64 = 2 * 1024 * 1024 * 1024;
/// A thumbnail is a fifth of the video, so even 8K stays far below this.
/// Anything larger is corrupt and is never read.
const MAX_FRAME_BYTES: i64 = 1024 * 1024;
/// Pins left behind by a crashed instance stop protecting their entry after
/// a week (a running instance re-pins whenever it opens a media).
const PIN_LIFETIME_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// Layout fields stored next to the keyframes, compared on every load.
struct StoredMetadata {
    fps: i64,
    slot_count: i64,
    duration_ms: i64,
    thumb_w: i64,
    thumb_h: i64,
}

/// Persisted storyboard metadata. Absence means a legacy/stale entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMeta {
    /// Sorted, unique keyframe PTS in milliseconds.
    pub keyframes: Vec<u64>,
    /// The scan reached EOF: no keyframe after the watermark is missing.
    pub keyframes_complete: bool,
    /// Resume watermark: everything before it has been scanned.
    pub keyframes_scanned_to_ms: u64,
}

/// One storyboard read back from the cache.
pub struct CachedStoryboard {
    pub layout: Layout,
    /// Pixel size of the stored JPEG frames.
    pub thumb: (usize, usize),
    /// Keyframe JPEGs sorted by PTS.
    pub keyframes: Vec<(u64, Frame)>,
    pub meta: StoredMeta,
}

/// SQLite-backed storyboard cache. One connection per app instance.
pub struct StoryboardCache {
    conn: Connection,
    budget_bytes: i64,
}

impl StoryboardCache {
    /// The app's unified cache database; `None` (with a log line) when it
    /// cannot be opened - playback must never depend on the cache.
    pub fn open_default() -> Option<Self> {
        let conn = crate::cache::open_default()?;
        Some(Self {
            conn,
            budget_bytes: DEFAULT_BUDGET_BYTES,
        })
    }

    /// Open (creating if needed) a cache at `path` with a byte budget.
    pub fn open(path: &Path, budget_bytes: i64) -> Result<Self, String> {
        let conn = crate::cache::open(path)?;
        Ok(Self {
            conn,
            budget_bytes,
        })
    }

    /// Load the keyframe grid of `key`, validated against `layout`.
    ///
    /// Entries without the metadata row (the old dense model) are stale and
    /// are removed.
    pub fn load(&mut self, key: &str, layout: Layout) -> Option<CachedStoryboard> {
        if !is_valid_key(key) {
            return None;
        }
        let metadata = match self.metadata(key) {
            Ok(metadata) => metadata?,
            Err(error) => {
                eprintln!("vidcraft: storyboard cache read failed: {error}");
                return None;
            }
        };
        let StoredMetadata {
            fps,
            slot_count,
            duration_ms,
            thumb_w,
            thumb_h,
        } = metadata;
        if fps != i64::from(layout.fps)
            || slot_count != layout.slot_count as i64
            || duration_ms != layout.duration_ms as i64
            || thumb_w <= 0
            || thumb_h <= 0
        {
            let _ = self.remove(key);
            return None;
        }
        let meta = match self.meta(key) {
            Ok(Some(meta)) => meta,
            Ok(None) => {
                // Legacy model entry (no keyframe metadata) is stale.
                let _ = self.remove(key);
                return None;
            }
            Err(error) => {
                eprintln!("vidcraft: storyboard cache read failed: {error}");
                let _ = self.remove(key);
                return None;
            }
        };
        let keyframes = match self.keyframes(key) {
            Ok(Some(frames)) => frames,
            Ok(None) => {
                let _ = self.remove(key);
                return None;
            }
            Err(error) => {
                eprintln!("vidcraft: storyboard cache read failed: {error}");
                let _ = self.remove(key);
                return None;
            }
        };
        let _ = self.touch(key);
        Some(CachedStoryboard {
            layout,
            thumb: (thumb_w as usize, thumb_h as usize),
            keyframes,
            meta,
        })
    }

    /// Layout a stored entry was written with, without needing the media.
    pub fn stored_layout(&self, key: &str) -> Option<Layout> {
        if !is_valid_key(key) {
            return None;
        }
        let metadata = self.metadata(key).ok()??;
        if metadata.fps <= 0 || metadata.slot_count <= 0 || metadata.duration_ms <= 0 {
            return None;
        }
        Some(Layout {
            fps: metadata.fps as u32,
            slot_count: metadata.slot_count as usize,
            duration_ms: metadata.duration_ms as u64,
        })
    }

    /// Pin the storyboard in use right now: eviction never removes it, no
    /// matter how many other previews are written meanwhile.
    pub fn pin(&self, key: &str) {
        if is_valid_key(key) {
            let _ = self.conn.execute(
                "INSERT OR REPLACE INTO storyboard_pins (key, pinned_at) VALUES (?1, ?2)",
                params![key, now_ms()],
            );
        }
    }

    /// The active storyboard ended (media closed): allow eviction again.
    pub fn unpin(&self, key: &str) {
        if is_valid_key(key) {
            let _ = self.conn.execute("DELETE FROM storyboard_pins WHERE key = ?1", [key]);
        }
    }

    /// Whether `key` is currently pinned (diagnostics/tests).
    pub fn is_pinned(&self, key: &str) -> bool {
        self.conn
            .query_row("SELECT 1 FROM storyboard_pins WHERE key = ?1", [key], |row| {
                row.get::<_, i64>(0)
            })
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    fn metadata(&self, key: &str) -> Result<Option<StoredMetadata>, String> {
        self.conn
            .query_row(
                "SELECT fps, slot_count, duration_ms, thumb_w, thumb_h
                 FROM storyboards WHERE key = ?1",
                [key],
                |row| {
                    Ok(StoredMetadata {
                        fps: row.get(0)?,
                        slot_count: row.get(1)?,
                        duration_ms: row.get(2)?,
                        thumb_w: row.get(3)?,
                        thumb_h: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(|error| format!("query metadata: {error}"))
    }

    fn meta(&self, key: &str) -> Result<Option<StoredMeta>, String> {
        let row: Option<(String, i64, i64)> = self
            .conn
            .query_row(
                "SELECT keyframes, keyframes_complete, keyframes_scanned_to_ms
                 FROM storyboard_meta WHERE key = ?1",
                [key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(|error| format!("query meta: {error}"))?;
        let Some((keyframes_json, complete, scanned_to)) = row else {
            return Ok(None);
        };
        let Some(mut keyframes) = parse_u64_list(&keyframes_json) else {
            return Ok(None);
        };
        keyframes.sort_unstable();
        keyframes.dedup();
        Ok(Some(StoredMeta {
            keyframes,
            keyframes_complete: complete != 0,
            keyframes_scanned_to_ms: scanned_to.max(0) as u64,
        }))
    }

    fn keyframes(&self, key: &str) -> Result<Option<Vec<(u64, Frame)>>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT pts_ms, jpeg FROM storyboard_keyframes
                 WHERE key = ?1 AND length(jpeg) <= ?2 ORDER BY pts_ms ASC",
            )
            .map_err(|error| format!("prepare keyframes: {error}"))?;
        let rows = statement
            .query_map(params![key, MAX_FRAME_BYTES], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
            })
            .map_err(|error| format!("query keyframes: {error}"))?;
        let mut frames = Vec::new();
        for row in rows {
            let (pts_ms, jpeg) = row.map_err(|error| format!("read keyframe: {error}"))?;
            let Ok(pts_ms) = u64::try_from(pts_ms) else {
                return Ok(None);
            };
            if !is_jpeg(&jpeg) {
                return Ok(None);
            }
            frames.push((pts_ms, Frame { data: jpeg }));
        }
        Ok(Some(frames))
    }

    /// Persist the keyframes decoded since the last checkpoint plus the
    /// current metadata/watermark. Safe to call often: it upserts, it never
    /// rewrites the whole grid.
    pub fn checkpoint(
        &mut self,
        key: &str,
        layout: Layout,
        thumb: (usize, usize),
        keyframes: &[(u64, &Frame)],
        meta: &StoredMeta,
    ) -> Result<(), String> {
        if !is_valid_key(key) {
            return Err(format!("invalid storyboard cache key {key:?}"));
        }
        let transaction = self
            .conn
            .transaction()
            .map_err(|error| format!("begin: {error}"))?;
        let existing = transaction
            .query_row(
                "SELECT fps, slot_count, duration_ms, thumb_w, thumb_h
                 FROM storyboards WHERE key = ?1",
                [key],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(|error| format!("query metadata: {error}"))?;
        if let Some((fps, slot_count, duration_ms, width, height)) = existing {
            if fps != i64::from(layout.fps)
                || slot_count != layout.slot_count as i64
                || duration_ms != layout.duration_ms as i64
                || width != thumb.0 as i64
                || height != thumb.1 as i64
            {
                transaction
                    .execute("DELETE FROM storyboards WHERE key = ?1", [key])
                    .map_err(|error| format!("replace entry: {error}"))?;
            }
        }
        transaction
            .execute(
                "INSERT OR IGNORE INTO storyboards
                    (key, fps, slot_count, duration_ms, thumb_w, thumb_h, bytes, last_used)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)",
                params![
                    key,
                    i64::from(layout.fps),
                    layout.slot_count as i64,
                    layout.duration_ms as i64,
                    thumb.0 as i64,
                    thumb.1 as i64,
                    now_ms()
                ],
            )
            .map_err(|error| format!("insert storyboard: {error}"))?;
        let mut meta_keyframes = meta.keyframes.clone();
        meta_keyframes.sort_unstable();
        meta_keyframes.dedup();
        transaction
            .execute(
                "INSERT OR REPLACE INTO storyboard_meta
                    (key, blocks, keyframes, keyframes_complete, keyframes_scanned_to_ms, dense_scanned_to_ms)
                 VALUES (?1, '[]', ?2, ?3, ?4, 0)",
                params![
                    key,
                    format_u64_list(&meta_keyframes),
                    if meta.keyframes_complete { 1i64 } else { 0i64 },
                    meta.keyframes_scanned_to_ms as i64
                ],
            )
            .map_err(|error| format!("insert meta: {error}"))?;
        {
            let mut insert = transaction
                .prepare("INSERT OR REPLACE INTO storyboard_keyframes (key, pts_ms, jpeg) VALUES (?1, ?2, ?3)")
                .map_err(|error| format!("prepare insert kf: {error}"))?;
            for (pts_ms, frame) in keyframes {
                insert
                    .execute(params![key, *pts_ms as i64, frame.data])
                    .map_err(|error| format!("insert keyframe {pts_ms}: {error}"))?;
            }
        }
        transaction
            .execute(
                "UPDATE storyboards SET
                    bytes = (SELECT COALESCE(SUM(length(jpeg)), 0)
                             FROM storyboard_keyframes WHERE key = ?1),
                    last_used = ?2
                 WHERE key = ?1",
                params![key, now_ms()],
            )
            .map_err(|error| format!("update entry: {error}"))?;
        transaction
            .commit()
            .map_err(|error| format!("commit: {error}"))?;
        self.evict()
    }

    /// Delete the least recently used storyboards until the stored JPEG
    /// bytes fit the budget.
    fn evict(&mut self) -> Result<(), String> {
        // Pins of crashed instances expire after a week; a live instance
        // re-pins its active storyboard every time it opens a media.
        let _ = self.conn.execute(
            "DELETE FROM storyboard_pins WHERE pinned_at < ?1",
            [now_ms() - PIN_LIFETIME_MS],
        );
        let mut total = self.total_bytes()?;
        while total > self.budget_bytes {
            let victim = self
                .conn
                .query_row(
                    "SELECT key, bytes FROM storyboards
                     WHERE key NOT IN (SELECT key FROM storyboard_pins)
                     ORDER BY last_used ASC, key ASC LIMIT 1",
                    [],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
                )
                .optional()
                .map_err(|error| format!("pick victim: {error}"))?;
            let Some((key, bytes)) = victim else {
                break;
            };
            self.remove(&key)?;
            total -= bytes;
        }
        Ok(())
    }

    /// Total stored JPEG bytes (the budget is about data, not file slack).
    pub fn total_bytes(&self) -> Result<i64, String> {
        self.conn
            .query_row(
                "SELECT COALESCE(SUM(bytes), 0) FROM storyboards",
                [],
                |row| row.get(0),
            )
            .map_err(|error| format!("sum bytes: {error}"))
    }

    fn remove(&self, key: &str) -> Result<(), String> {
        // Explicit cleanup for clarity; the FK cascade also covers children.
        let _ = self
            .conn
            .execute("DELETE FROM storyboard_keyframes WHERE key = ?1", [key]);
        let _ = self
            .conn
            .execute("DELETE FROM storyboard_meta WHERE key = ?1", [key]);
        self.conn
            .execute("DELETE FROM storyboards WHERE key = ?1", [key])
            .map_err(|error| format!("delete {key}: {error}"))?;
        Ok(())
    }

    fn touch(&self, key: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE storyboards SET last_used = ?2 WHERE key = ?1",
                params![key, now_ms()],
            )
            .map_err(|error| format!("touch {key}: {error}"))?;
        Ok(())
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// Cache keys are 16 hex characters (the file id).
fn is_valid_key(key: &str) -> bool {
    key.len() == 16 && key.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// A complete JPEG image (MJPEG frame).
fn is_jpeg(data: &[u8]) -> bool {
    data.len() > 4 && data.starts_with(&[0xff, 0xd8]) && data.ends_with(&[0xff, 0xd9])
}

fn format_u64_list(values: &[u64]) -> String {
    let mut out = String::from("[");
    for (i, v) in values.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&v.to_string());
    }
    out.push(']');
    out
}

fn parse_u64_list(text: &str) -> Option<Vec<u64>> {
    let inner = text.trim().strip_prefix('[')?.strip_suffix(']')?;
    if inner.trim().is_empty() {
        return Some(Vec::new());
    }
    inner
        .split(',')
        .map(|part| part.trim().parse::<u64>().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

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
            .checkpoint("0123456789abcdef", layout, (64, 36), &[(0, &a)], &meta(vec![0], false, 0))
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
            .checkpoint("0123456789abcdef", layout, (64, 36), &[(0, &a)], &meta(vec![0], true, 1000))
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
            .checkpoint("0123456789abcdef", layout, (64, 36), &[(0, &a)], &meta(vec![0], true, 1000))
            .unwrap();
        // Break the JPEG marker directly in the DB.
        cache
            .conn
            .execute("UPDATE storyboard_keyframes SET jpeg = x'00' WHERE key = ?1", ["0123456789abcdef"])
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
            .checkpoint("aaaaaaaaaaaaaaaa", layout, (64, 36), &[(0, &a)], &meta(vec![0], true, 1000))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        cache
            .checkpoint("bbbbbbbbbbbbbbbb", layout, (64, 36), &[(0, &a)], &meta(vec![0], true, 1000))
            .unwrap();
        assert!(cache.load("bbbbbbbbbbbbbbbb", layout).is_some());
        assert!(cache.load("aaaaaaaaaaaaaaaa", layout).is_none(), "oldest evicted");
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
            .checkpoint("aaaaaaaaaaaaaaaa", layout, (64, 36), &[(0, &a)], &meta(vec![0], true, 1000))
            .unwrap();
        cache.pin("aaaaaaaaaaaaaaaa");
        assert!(cache.is_pinned("aaaaaaaaaaaaaaaa"));
        std::thread::sleep(std::time::Duration::from_millis(5));
        let b = frame(2);
        cache
            .checkpoint("bbbbbbbbbbbbbbbb", layout, (64, 36), &[(0, &b)], &meta(vec![0], true, 1000))
            .unwrap();
        // The pinned (oldest) entry survives; the new one is the only victim.
        assert!(cache.load("aaaaaaaaaaaaaaaa", layout).is_some(), "pinned entry must survive");
        assert!(cache.load("bbbbbbbbbbbbbbbb", layout).is_none());
        // Once unpinned it is evictable again.
        cache.unpin("aaaaaaaaaaaaaaaa");
        assert!(!cache.is_pinned("aaaaaaaaaaaaaaaa"));
        let c = frame(3);
        cache
            .checkpoint("cccccccccccccccc", layout, (64, 36), &[(0, &c)], &meta(vec![0], true, 1000))
            .unwrap();
        assert!(cache.load("aaaaaaaaaaaaaaaa", layout).is_none(), "unpinned oldest is evicted");
        cleanup(&path);
    }

    #[test]
    fn invalid_keys_are_rejected() {
        let path = temp_db("keys");
        let mut cache = StoryboardCache::open(&path, DEFAULT_BUDGET_BYTES).unwrap();
        let a = frame(1);
        assert!(cache
            .checkpoint("../etc/passwd", layout(10), (64, 36), &[(0, &a)], &meta(vec![0], true, 0))
            .is_err());
        assert!(cache.load("not-a-key", layout(10)).is_none());
        cleanup(&path);
    }
}
