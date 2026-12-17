//! Persistent storyboard cache (SQLite): a complete storyboard is stored so
//! reopening a video does not decode every thumbnail again.
//!
//! Location: `$XDG_CACHE_HOME/VidCraft/storyboard.db` (fallback
//! `~/.cache/VidCraft/storyboard.db`). Stored JPEG bytes are capped at
//! [`DEFAULT_BUDGET_BYTES`] (2 GiB); the least recently used storyboard is
//! evicted first. The directory is private (0700) and the database 0600.
//!
//! Everything read back is untrusted input: the layout must match the
//! request, slot indexes and JPEG markers are validated, and frame lengths
//! are capped before anything is read into memory.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};

use super::generator::Frame;
use super::map::Layout;

/// User decision (2026-12-17): 2 GiB of stored storyboards, oldest evicted
/// first.
pub const DEFAULT_BUDGET_BYTES: i64 = 2 * 1024 * 1024 * 1024;
/// Bump when the stored data or its validation fields change: an older cache
/// is discarded, never trusted.
const FORMAT_VERSION: i64 = 1;
/// A thumbnail is a fifth of the video, so even 8K stays far below this.
/// Anything larger is corrupt and is never read.
const MAX_FRAME_BYTES: i64 = 1024 * 1024;

/// Layout fields stored next to the frames, compared on every load.
struct StoredMetadata {
    fps: i64,
    slot_count: i64,
    duration_ms: i64,
    thumb_w: i64,
    thumb_h: i64,
}

/// One storyboard read back from the cache.
pub struct CachedStoryboard {
    pub layout: Layout,
    /// Pixel size of the stored JPEG frames.
    pub thumb: (usize, usize),
    /// One entry per slot; `None` = still to decode (resume).
    pub frames: Vec<Option<Frame>>,
    /// Every slot is present: no generation needed at all.
    pub complete: bool,
}

/// SQLite-backed storyboard cache. One connection per app instance.
pub struct StoryboardCache {
    conn: Connection,
    budget_bytes: i64,
}

impl StoryboardCache {
    /// The app's cache under the XDG cache dir; `None` (with a log line) when
    /// it cannot be opened - playback must never depend on the cache.
    pub fn open_default() -> Option<Self> {
        let base = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
        let path = base.join("VidCraft").join("storyboard.db");
        match Self::open(&path, DEFAULT_BUDGET_BYTES) {
            Ok(cache) => Some(cache),
            Err(error) => {
                eprintln!("vidcraft: storyboard cache disabled: {error}");
                None
            }
        }
    }

    /// Open (creating if needed) a cache at `path` with a byte budget.
    pub fn open(path: &Path, budget_bytes: i64) -> Result<Self, String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|error| format!("create {}: {error}", dir.display()))?;
            restrict_permissions(dir, 0o700);
        }
        let conn = Connection::open(path)
            .map_err(|error| format!("open {}: {error}", path.display()))?;
        restrict_permissions(path, 0o600);
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|error| format!("busy timeout: {error}"))?;
        // A cache does not need durable commits; normal keeps it safe enough.
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(|error| format!("synchronous: {error}"))?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(|error| format!("foreign keys: {error}"))?;
        Self::init_schema(&conn)?;
        Ok(Self {
            conn,
            budget_bytes,
        })
    }

    fn init_schema(conn: &Connection) -> Result<(), String> {
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|error| format!("user_version: {error}"))?;
        if version != FORMAT_VERSION {
            // A cache is disposable: discard an incompatible file.
            conn.execute_batch("DROP TABLE IF EXISTS frames; DROP TABLE IF EXISTS storyboards;")
                .map_err(|error| format!("drop old cache: {error}"))?;
        }
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS storyboards (
                key TEXT PRIMARY KEY,
                fps INTEGER NOT NULL,
                slot_count INTEGER NOT NULL,
                duration_ms INTEGER NOT NULL,
                thumb_w INTEGER NOT NULL,
                thumb_h INTEGER NOT NULL,
                bytes INTEGER NOT NULL,
                last_used INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS frames (
                key TEXT NOT NULL REFERENCES storyboards(key) ON DELETE CASCADE,
                slot INTEGER NOT NULL,
                jpeg BLOB NOT NULL,
                PRIMARY KEY (key, slot)
            ) WITHOUT ROWID;
            CREATE INDEX IF NOT EXISTS storyboards_last_used
                ON storyboards(last_used);",
        )
        .map_err(|error| format!("create schema: {error}"))?;
        conn.pragma_update(None, "user_version", FORMAT_VERSION)
            .map_err(|error| format!("set user_version: {error}"))
    }

    /// Load the storyboard for `key` (possibly partial: resume), or `None`
    /// when it is absent, stale (layout mismatch) or corrupt. A rejected
    /// entry is deleted so it is never read again.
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
            // Parameters changed since it was stored: never mix layouts.
            let _ = self.remove(key);
            return None;
        }
        let frames = match self.frames(key, layout.slot_count) {
            Ok(frames) => frames,
            Err(error) => {
                eprintln!("vidcraft: storyboard cache read failed: {error}");
                let _ = self.remove(key);
                return None;
            }
        };
        let frames = frames?;
        let complete = frames.iter().all(Option::is_some);
        let _ = self.touch(key);
        Some(CachedStoryboard {
            layout,
            thumb: (thumb_w as usize, thumb_h as usize),
            frames,
            complete,
        })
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

    fn frames(&self, key: &str, slot_count: usize) -> Result<Option<Vec<Option<Frame>>>, String> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT slot, jpeg FROM frames
                 WHERE key = ?1 AND length(jpeg) <= ?2",
            )
            .map_err(|error| format!("prepare frames: {error}"))?;
        let rows = statement
            .query_map(params![key, MAX_FRAME_BYTES], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
            })
            .map_err(|error| format!("query frames: {error}"))?;
        let mut frames = vec![None; slot_count];
        for row in rows {
            let (slot, jpeg) = row.map_err(|error| format!("read frame: {error}"))?;
            let Ok(slot) = usize::try_from(slot) else {
                return Ok(None);
            };
            if slot >= slot_count || !is_jpeg(&jpeg) {
                return Ok(None);
            }
            frames[slot] = Some(Frame { data: jpeg });
        }
        // Holes are a saved partial storyboard (resume), not corruption:
        // writes are transactional, so a committed entry is consistent.
        Ok(Some(frames))
    }

    /// Store a complete storyboard, replacing an older entry for the same
    /// key, then enforce the budget.
    pub fn store(
        &mut self,
        key: &str,
        layout: Layout,
        thumb: (usize, usize),
        frames: &[Option<Frame>],
    ) -> Result<(), String> {
        self.store_at(key, layout, thumb, frames, now_ms())
    }

    fn store_at(
        &mut self,
        key: &str,
        layout: Layout,
        thumb: (usize, usize),
        frames: &[Option<Frame>],
        last_used: i64,
    ) -> Result<(), String> {
        if !is_valid_key(key) {
            return Err(format!("invalid storyboard cache key {key:?}"));
        }
        if frames.len() != layout.slot_count {
            return Err(format!(
                "storyboard has {} frames for {} slots",
                frames.len(),
                layout.slot_count
            ));
        }
        let transaction = self
            .conn
            .transaction()
            .map_err(|error| format!("begin: {error}"))?;
        transaction
            .execute("DELETE FROM frames WHERE key = ?1", [key])
            .map_err(|error| format!("clear frames: {error}"))?;
        transaction
            .execute("DELETE FROM storyboards WHERE key = ?1", [key])
            .map_err(|error| format!("clear storyboard: {error}"))?;
        let bytes: i64 = frames
            .iter()
            .flatten()
            .map(|frame| frame.data.len() as i64)
            .sum();
        // Parent row first: frames reference it (foreign keys are ON).
        transaction
            .execute(
                "INSERT INTO storyboards
                    (key, fps, slot_count, duration_ms, thumb_w, thumb_h, bytes, last_used)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    key,
                    i64::from(layout.fps),
                    layout.slot_count as i64,
                    layout.duration_ms as i64,
                    thumb.0 as i64,
                    thumb.1 as i64,
                    bytes,
                    last_used
                ],
            )
            .map_err(|error| format!("insert storyboard: {error}"))?;
        {
            let mut insert = transaction
                .prepare("INSERT INTO frames (key, slot, jpeg) VALUES (?1, ?2, ?3)")
                .map_err(|error| format!("prepare insert: {error}"))?;
            for (slot, frame) in frames.iter().enumerate() {
                let Some(frame) = frame else {
                    continue;
                };
                insert
                    .execute(params![key, slot as i64, frame.data])
                    .map_err(|error| format!("insert frame {slot}: {error}"))?;
            }
        }
        transaction
            .commit()
            .map_err(|error| format!("commit: {error}"))?;
        self.evict()
    }

    /// Persist the frames decoded so far (resume support): creates the entry
    /// if needed, inserts the given slots and enforces the budget. Safe to
    /// call often; a killed app can then continue instead of starting over.
    pub fn checkpoint(
        &mut self,
        key: &str,
        layout: Layout,
        thumb: (usize, usize),
        frames: &[(usize, &Frame)],
    ) -> Result<(), String> {
        if !is_valid_key(key) {
            return Err(format!("invalid storyboard cache key {key:?}"));
        }
        if frames.is_empty() {
            return Ok(());
        }
        if let Some((slot, _)) = frames.iter().find(|(slot, _)| *slot >= layout.slot_count) {
            return Err(format!("slot {slot} outside {} slots", layout.slot_count));
        }
        let transaction = self
            .conn
            .transaction()
            .map_err(|error| format!("begin: {error}"))?;
        // An entry describing other parameters can never be mixed with this one.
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
        {
            let mut insert = transaction
                .prepare("INSERT OR REPLACE INTO frames (key, slot, jpeg) VALUES (?1, ?2, ?3)")
                .map_err(|error| format!("prepare insert: {error}"))?;
            for (slot, frame) in frames {
                insert
                    .execute(params![key, *slot as i64, frame.data])
                    .map_err(|error| format!("insert frame {slot}: {error}"))?;
            }
        }
        // A replaced slot could differ in size: recount instead of adding up.
        transaction
            .execute(
                "UPDATE storyboards SET
                    bytes = (SELECT COALESCE(SUM(length(jpeg)), 0)
                             FROM frames WHERE key = ?1),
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
        let mut total = self.total_bytes()?;
        while total > self.budget_bytes {
            let victim = self
                .conn
                .query_row(
                    "SELECT key, bytes FROM storyboards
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

/// Milliseconds since the Unix epoch (LRU ordering only).
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// Cache keys come from `file_id::key_for`: 16 hex digits, never a path.
fn is_valid_key(key: &str) -> bool {
    key.len() == 16 && key.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// A complete JPEG image (MJPEG frame).
fn is_jpeg(data: &[u8]) -> bool {
    data.len() > 4 && data.starts_with(&[0xff, 0xd8]) && data.ends_with(&[0xff, 0xd9])
}

/// The cache holds video content: keep it private to the user.
fn restrict_permissions(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(error) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)) {
            eprintln!(
                "vidcraft: cannot restrict permissions of {}: {error}",
                path.display()
            );
        }
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn complete(slot_count: usize, fill: u8) -> Vec<Option<Frame>> {
        (0..slot_count).map(|_| Some(frame(fill))).collect()
    }

    #[test]
    fn roundtrip_and_layout_validation() {
        let path = temp_db("roundtrip");
        let mut cache = StoryboardCache::open(&path, DEFAULT_BUDGET_BYTES).unwrap();
        let layout = layout(10);
        let frames = complete(10, 7);
        cache.store("0123456789abcdef", layout, (64, 36), &frames).unwrap();
        let loaded = cache.load("0123456789abcdef", layout).expect("cached");
        assert_eq!(loaded.layout, layout);
        assert_eq!(loaded.thumb, (64, 36));
        assert_eq!(loaded.frames, frames);
        assert!(loaded.complete);
        assert_eq!(cache.total_bytes().unwrap(), 10 * 6);
        // A different layout must never be reused (and is removed).
        assert!(cache.load("0123456789abcdef", Layout { fps: 5, ..layout }).is_none());
        assert!(cache.load("0123456789abcdef", layout).is_none());
        // Keys that are not file_id hex are rejected outright.
        assert!(cache.load("../../etc/passwd", layout).is_none());
        cleanup(&path);
    }

    #[test]
    fn oldest_storyboard_is_evicted_over_the_budget() {
        let path = temp_db("evict");
        // Two 10-slot storyboards of 6-byte frames = 60 bytes each; a budget
        // of 100 forces the oldest one out when the second is stored.
        let mut cache = StoryboardCache::open(&path, 100).unwrap();
        let layout = layout(10);
        cache.store_at("aaaaaaaaaaaaaaaa", layout, (64, 36), &complete(10, 1), 1_000).unwrap();
        cache.store_at("bbbbbbbbbbbbbbbb", layout, (64, 36), &complete(10, 2), 2_000).unwrap();
        assert_eq!(cache.total_bytes().unwrap(), 60);
        assert!(cache.load("aaaaaaaaaaaaaaaa", layout).is_none());
        assert!(cache.load("bbbbbbbbbbbbbbbb", layout).is_some());
        // A read refreshes the LRU order: an entry stored later but with an
        // older last_used is evicted first.
        cache
            .store_at("cccccccccccccccc", layout, (64, 36), &complete(10, 3), 1_500)
            .unwrap();
        assert!(cache.load("cccccccccccccccc", layout).is_none());
        assert!(cache.load("bbbbbbbbbbbbbbbb", layout).is_some());
        cleanup(&path);
    }

    #[test]
    fn corrupt_entries_are_rejected_but_partial_ones_are_kept() {
        let path = temp_db("corrupt");
        let mut cache = StoryboardCache::open(&path, DEFAULT_BUDGET_BYTES).unwrap();
        let layout = layout(4);
        cache.store("cccccccccccccccc", layout, (64, 36), &complete(4, 3)).unwrap();
        // Break one JPEG marker: the whole entry is untrusted.
        cache
            .conn
            .execute("UPDATE frames SET jpeg = x'0102' WHERE slot = 2", [])
            .unwrap();
        assert!(cache.load("cccccccccccccccc", layout).is_none());
        // A saved partial entry (missing slot) is valid: it is resumed.
        cache.store("dddddddddddddddd", layout, (64, 36), &complete(4, 4)).unwrap();
        cache
            .conn
            .execute("DELETE FROM frames WHERE slot = 1", [])
            .unwrap();
        let loaded = cache.load("dddddddddddddddd", layout).expect("partial");
        assert!(!loaded.complete);
        assert_eq!(loaded.frames.iter().flatten().count(), 3);
        cleanup(&path);
    }

    #[test]
    fn checkpoints_accumulate_for_resume() {
        let path = temp_db("checkpoint");
        let mut cache = StoryboardCache::open(&path, DEFAULT_BUDGET_BYTES).unwrap();
        let layout = layout(10);
        let (first, second, third) = (frame(1), frame(2), frame(3));
        cache
            .checkpoint("ffffffffffffffff", layout, (64, 36), &[(0, &first), (1, &second)])
            .unwrap();
        let loaded = cache.load("ffffffffffffffff", layout).expect("partial");
        assert!(!loaded.complete);
        assert_eq!(loaded.frames[0].as_ref(), Some(&first));
        assert_eq!(loaded.frames[1].as_ref(), Some(&second));
        assert!(loaded.frames[2].is_none());
        // A later checkpoint continues the same entry.
        cache
            .checkpoint("ffffffffffffffff", layout, (64, 36), &[(2, &third)])
            .unwrap();
        let loaded = cache.load("ffffffffffffffff", layout).unwrap();
        assert_eq!(loaded.frames.iter().flatten().count(), 3);
        assert_eq!(cache.total_bytes().unwrap(), 18);
        cleanup(&path);
    }

    #[cfg(unix)]
    #[test]
    fn cache_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let path = temp_db("perms");
        let _cache = StoryboardCache::open(&path, DEFAULT_BUDGET_BYTES).unwrap();
        let dir = path.parent().unwrap();
        assert_eq!(
            std::fs::metadata(dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        cleanup(&path);
    }

    /// Manual probe: store/load timing for a realistic 60 s storyboard
    /// (1800 frames of ~6.4 KB, the measured 1080p average at 1/5 size).
    #[test]
    #[ignore = "manual probe: SQLite store/load throughput"]
    fn probe_storyboard_cache_throughput() {
        let path = temp_db("throughput");
        let mut cache = StoryboardCache::open(&path, DEFAULT_BUDGET_BYTES).unwrap();
        let layout = Layout {
            duration_ms: 60_000,
            slot_count: 1800,
            fps: 30,
        };
        let frames: Vec<Option<Frame>> = (0..1800)
            .map(|index| {
                let mut data = vec![0xff, 0xd8];
                data.extend(std::iter::repeat_n((index % 251) as u8, 6418));
                data.extend_from_slice(&[0xff, 0xd9]);
                Some(Frame { data })
            })
            .collect();
        let started = std::time::Instant::now();
        cache.store("eeeeeeeeeeeeeeee", layout, (384, 216), &frames).unwrap();
        let store_ms = started.elapsed().as_millis();
        let started = std::time::Instant::now();
        let loaded = cache.load("eeeeeeeeeeeeeeee", layout).unwrap();
        let load_ms = started.elapsed().as_millis();
        eprintln!(
            "cache probe: {} frames, {} bytes, store={store_ms} ms, load={load_ms} ms",
            frames.len(),
            cache.total_bytes().unwrap()
        );
        assert_eq!(loaded.frames, frames);
        cleanup(&path);
    }
}
