//! Persistent storyboard cache: a complete storyboard is stored so reopening
//! a video does not decode every thumbnail again.
//!
//! It uses the unified VidCraft cache database (`$XDG_CACHE_HOME/VidCraft/
//! cache.db`, see [`crate::cache`]) with its own tables. Stored JPEG bytes are
//! capped at [`DEFAULT_BUDGET_BYTES`] (2 GiB); the least recently used
//! storyboard is evicted first.
//!
//! Everything read back is untrusted input: the layout must match the
//! request, slot indexes and JPEG markers are validated, and frame lengths
//! are capped before anything is read into memory.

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

/// Layout fields stored next to the frames, compared on every load.
struct StoredMetadata {
    fps: i64,
    slot_count: i64,
    duration_ms: i64,
    thumb_w: i64,
    thumb_h: i64,
}

/// Persisted storyboard metadata (new model). Absence means legacy/stale entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMeta {
    pub blocks: Vec<(u64, u64, bool)>, // (start_ms, end_ms, dense)
    pub keyframes: Vec<u64>,
    pub keyframes_complete: bool,
    pub keyframes_scanned_to_ms: u64,
    pub dense_scanned_to_ms: u64,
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

/// New-model cache payload.
pub struct CachedStoryboardV2 {
    pub layout: Layout,
    pub thumb: (usize, usize),
    pub dense_frames: Vec<Option<Frame>>,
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

    /// Legacy loader (old full-cache model). Kept for compatibility in code paths
    /// that still use the old generator during migration.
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
        // New model entries are not valid for the old loader.
        if self.has_meta(key).unwrap_or(false) {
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

    /// Load the new-model storyboard (meta + dense frames + sparse keyframes).
    /// Old entries without meta are treated as stale and removed.
    pub fn load_v2(&mut self, key: &str, layout: Layout) -> Option<CachedStoryboardV2> {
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
                // Legacy model entry (no v2 meta) is stale per plan.
                let _ = self.remove(key);
                return None;
            }
            Err(error) => {
                eprintln!("vidcraft: storyboard cache read failed: {error}");
                let _ = self.remove(key);
                return None;
            }
        };
        let dense_frames = match self.frames(key, layout.slot_count) {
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
        Some(CachedStoryboardV2 {
            layout,
            thumb: (thumb_w as usize, thumb_h as usize),
            dense_frames,
            keyframes,
            meta,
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
        Ok(Some(frames))
    }

    fn has_meta(&self, key: &str) -> Result<bool, String> {
        let exists: Option<i64> = self
            .conn
            .query_row("SELECT 1 FROM storyboard_meta WHERE key = ?1", [key], |row| row.get(0))
            .optional()
            .map_err(|error| format!("query meta: {error}"))?;
        Ok(exists.is_some())
    }

    fn meta(&self, key: &str) -> Result<Option<StoredMeta>, String> {
        let row: Option<(String, String, i64, i64, i64)> = self
            .conn
            .query_row(
                "SELECT blocks, keyframes, keyframes_complete, keyframes_scanned_to_ms, dense_scanned_to_ms
                 FROM storyboard_meta WHERE key = ?1",
                [key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )
            .optional()
            .map_err(|error| format!("query meta: {error}"))?;
        let Some((blocks_json, keyframes_json, complete, scanned_to, dense_to)) = row else {
            return Ok(None);
        };
        let blocks_raw = parse_blocks(&blocks_json).ok_or_else(|| "parse blocks".to_string())?;
        let mut keyframes = parse_u64_list(&keyframes_json).ok_or_else(|| "parse keyframes".to_string())?;
        keyframes.sort_unstable();
        keyframes.dedup();
        // basic validation
        for (s, e, _) in &blocks_raw {
            if *e < *s {
                return Ok(None);
            }
        }
        Ok(Some(StoredMeta {
            blocks: blocks_raw,
            keyframes,
            keyframes_complete: complete != 0,
            keyframes_scanned_to_ms: scanned_to.max(0) as u64,
            dense_scanned_to_ms: dense_to.max(0) as u64,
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
        let mut out = Vec::new();
        for row in rows {
            let (pts_ms, jpeg) = row.map_err(|error| format!("read keyframe: {error}"))?;
            if pts_ms < 0 || !is_jpeg(&jpeg) {
                return Ok(None);
            }
            out.push((pts_ms as u64, Frame { data: jpeg }));
        }
        Ok(Some(out))
    }

    /// Store a complete storyboard, replacing an older entry for the same
    /// key, then enforce the budget. (Legacy model; still used by old tests.)
    pub fn store(
        &mut self,
        key: &str,
        layout: Layout,
        thumb: (usize, usize),
        frames: &[Option<Frame>],
    ) -> Result<(), String> {
        self.store_at(key, layout, thumb, frames, now_ms())
    }

    /// Store v2 model data. `dense_frames` are only slots from dense blocks.
    /// `keyframe_jpegs` are only keyframes from sparse blocks (policy D15).
    #[allow(clippy::too_many_arguments)]
    pub fn store_v2(
        &mut self,
        key: &str,
        layout: Layout,
        thumb: (usize, usize),
        dense_frames: &[Option<Frame>],
        keyframe_jpegs: &[(u64, Frame)],
        meta: &StoredMeta,
    ) -> Result<(), String> {
        self.store_v2_at(key, layout, thumb, dense_frames, keyframe_jpegs, meta, now_ms())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn store_v2_at(
        &mut self,
        key: &str,
        layout: Layout,
        thumb: (usize, usize),
        dense_frames: &[Option<Frame>],
        keyframe_jpegs: &[(u64, Frame)],
        meta: &StoredMeta,
        last_used: i64,
    ) -> Result<(), String> {
        if !is_valid_key(key) {
            return Err(format!("invalid storyboard cache key {key:?}"));
        }
        if dense_frames.len() != layout.slot_count {
            return Err(format!("storyboard has {} frames for {} slots", dense_frames.len(), layout.slot_count));
        }
        let blocks_json = format_blocks(&meta.blocks);
        let mut kf_pts = meta.keyframes.clone();
        kf_pts.sort_unstable();
        kf_pts.dedup();
        let keyframes_json = format_u64_list(&kf_pts);
        let transaction = self.conn.transaction().map_err(|error| format!("begin: {error}"))?;
        transaction.execute("DELETE FROM frames WHERE key = ?1", [key]).map_err(|e| format!("clear frames: {e}"))?;
        transaction.execute("DELETE FROM storyboard_keyframes WHERE key = ?1", [key]).map_err(|e| format!("clear keyframes: {e}"))?;
        transaction.execute("DELETE FROM storyboard_meta WHERE key = ?1", [key]).map_err(|e| format!("clear meta: {e}"))?;
        transaction.execute("DELETE FROM storyboards WHERE key = ?1", [key]).map_err(|e| format!("clear storyboard: {e}"))?;

        let dense_bytes: i64 = dense_frames.iter().flatten().map(|f| f.data.len() as i64).sum();
        let kf_bytes: i64 = keyframe_jpegs.iter().map(|(_, f)| f.data.len() as i64).sum();
        let bytes = dense_bytes + kf_bytes;
        transaction.execute(
            "INSERT INTO storyboards
                (key, fps, slot_count, duration_ms, thumb_w, thumb_h, bytes, last_used)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![key, i64::from(layout.fps), layout.slot_count as i64, layout.duration_ms as i64,
                thumb.0 as i64, thumb.1 as i64, bytes, last_used],
        ).map_err(|e| format!("insert storyboard: {e}"))?;
        transaction.execute(
            "INSERT INTO storyboard_meta
                (key, blocks, keyframes, keyframes_complete, keyframes_scanned_to_ms, dense_scanned_to_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![key, blocks_json, keyframes_json, if meta.keyframes_complete {1i64} else {0i64},
                meta.keyframes_scanned_to_ms as i64, meta.dense_scanned_to_ms as i64],
        ).map_err(|e| format!("insert meta: {e}"))?;
        {
            let mut insert = transaction.prepare("INSERT INTO frames (key, slot, jpeg) VALUES (?1, ?2, ?3)")
                .map_err(|e| format!("prepare insert: {e}"))?;
            for (slot, frame) in dense_frames.iter().enumerate() {
                let Some(frame) = frame else { continue; };
                insert.execute(params![key, slot as i64, frame.data]).map_err(|e| format!("insert frame {slot}: {e}"))?;
            }
        }
        {
            let mut insert = transaction.prepare("INSERT OR REPLACE INTO storyboard_keyframes (key, pts_ms, jpeg) VALUES (?1, ?2, ?3)")
                .map_err(|e| format!("prepare insert kf: {e}"))?;
            for (pts_ms, frame) in keyframe_jpegs {
                insert.execute(params![key, *pts_ms as i64, frame.data]).map_err(|e| format!("insert keyframe {pts_ms}: {e}"))?;
            }
        }
        transaction.commit().map_err(|error| format!("commit: {error}"))?;
        self.evict()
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
                             FROM frames WHERE key = ?1)
                          + (SELECT COALESCE(SUM(length(jpeg)), 0)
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

    /// Incremental v2 checkpoint: upserts only the frames decoded since the
    /// last checkpoint plus the current meta/watermarks. Unlike [`store_v2`]
    /// it never rewrites the whole storyboard, so it is safe to call often.
    #[allow(clippy::too_many_arguments)]
    pub fn checkpoint_v2(
        &mut self,
        key: &str,
        layout: Layout,
        thumb: (usize, usize),
        dense: &[(usize, &Frame)],
        keyframes: &[(u64, &Frame)],
        meta: &StoredMeta,
    ) -> Result<(), String> {
        if !is_valid_key(key) {
            return Err(format!("invalid storyboard cache key {key:?}"));
        }
        if let Some((slot, _)) = dense.iter().find(|(slot, _)| *slot >= layout.slot_count) {
            return Err(format!("slot {slot} outside {} slots", layout.slot_count));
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
        let mut kf_pts = meta.keyframes.clone();
        kf_pts.sort_unstable();
        kf_pts.dedup();
        transaction
            .execute(
                "INSERT OR REPLACE INTO storyboard_meta
                    (key, blocks, keyframes, keyframes_complete, keyframes_scanned_to_ms, dense_scanned_to_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    key,
                    format_blocks(&meta.blocks),
                    format_u64_list(&kf_pts),
                    if meta.keyframes_complete { 1i64 } else { 0i64 },
                    meta.keyframes_scanned_to_ms as i64,
                    meta.dense_scanned_to_ms as i64
                ],
            )
            .map_err(|error| format!("insert meta: {error}"))?;
        {
            let mut insert = transaction
                .prepare("INSERT OR REPLACE INTO frames (key, slot, jpeg) VALUES (?1, ?2, ?3)")
                .map_err(|error| format!("prepare insert: {error}"))?;
            for (slot, frame) in dense {
                insert
                    .execute(params![key, *slot as i64, frame.data])
                    .map_err(|error| format!("insert frame {slot}: {error}"))?;
            }
        }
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
                             FROM frames WHERE key = ?1)
                          + (SELECT COALESCE(SUM(length(jpeg)), 0)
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
        // explicit cleanup for clarity; FK cascade also handles children
        let _ = self.conn.execute("DELETE FROM frames WHERE key = ?1", [key]);
        let _ = self.conn.execute("DELETE FROM storyboard_keyframes WHERE key = ?1", [key]);
        let _ = self.conn.execute("DELETE FROM storyboard_meta WHERE key = ?1", [key]);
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

fn format_u64_list(values: &[u64]) -> String {
    let mut out = String::from("[");
    for (i, v) in values.iter().enumerate() {
        if i > 0 { out.push(','); }
        out.push_str(&v.to_string());
    }
    out.push(']');
    out
}

fn parse_u64_list(s: &str) -> Option<Vec<u64>> {
    let s = s.trim();
    if !s.starts_with('[') || !s.ends_with(']') { return None; }
    let inner = s[1..s.len()-1].trim();
    if inner.is_empty() { return Some(Vec::new()); }
    let mut out = Vec::new();
    for part in inner.split(',') {
        out.push(part.trim().parse::<u64>().ok()?);
    }
    Some(out)
}

fn format_blocks(blocks: &[(u64, u64, bool)]) -> String {
    let mut out = String::from("[");
    for (i, (s, e, dense)) in blocks.iter().enumerate() {
        if i > 0 { out.push(','); }
        out.push_str(&format!("[{s},{e},{}]", if *dense { "true" } else { "false" }));
    }
    out.push(']');
    out
}

fn parse_blocks(s: &str) -> Option<Vec<(u64, u64, bool)>> {
    let s = s.trim();
    if !s.starts_with('[') || !s.ends_with(']') { return None; }
    let inner = s[1..s.len()-1].trim();
    if inner.is_empty() { return Some(Vec::new()); }
    let mut out = Vec::new();
    let mut rest = inner;
    while !rest.is_empty() {
        rest = rest.trim_start_matches(|c: char| c == ',' || c.is_whitespace());
        if rest.is_empty() { break; }
        if !rest.starts_with('[') { return None; }
        let end = rest.find(']')?;
        let body = &rest[1..end];
        let parts: Vec<&str> = body.split(',').map(|p| p.trim()).collect();
        if parts.len() != 3 { return None; }
        let start = parts[0].parse::<u64>().ok()?;
        let end_ms = parts[1].parse::<u64>().ok()?;
        let dense = match parts[2] {
            "true" => true,
            "false" => false,
            _ => return None,
        };
        out.push((start, end_ms, dense));
        rest = &rest[end+1..];
    }
    Some(out)
}

/// The cache holds video content: keep it private to the user.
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

    #[test]
    fn v2_roundtrip_stores_dense_and_sparse_keyframes() {
        let path = temp_db("v2");
        let mut cache = StoryboardCache::open(&path, DEFAULT_BUDGET_BYTES).unwrap();
        let layout = layout(10);
        let mut dense = vec![None; 10];
        dense[0] = Some(frame(1));
        dense[2] = Some(frame(2)); // only dense slots
        let keyframes = vec![(5000u64, frame(9))]; // sparse block keyframe jpeg
        let meta = StoredMeta {
            blocks: vec![(0, 5000, true), (5000, 10000, false)],
            keyframes: vec![0, 5000, 9000],
            keyframes_complete: true,
            keyframes_scanned_to_ms: 10000,
            dense_scanned_to_ms: 2000,
        };
        cache.store_v2("0123456789abcdef", layout, (64, 36), &dense, &keyframes, &meta).unwrap();
        let loaded = cache.load_v2("0123456789abcdef", layout).expect("v2");
        assert_eq!(loaded.thumb, (64, 36));
        assert_eq!(loaded.meta, meta);
        assert_eq!(loaded.keyframes.len(), 1);
        assert_eq!(loaded.keyframes[0].0, 5000);
        assert!(loaded.dense_frames[0].is_some());
        assert!(loaded.dense_frames[1].is_none());
        assert!(loaded.dense_frames[2].is_some());
        // old loader rejects v2 entry (has meta)
        assert!(cache.load("0123456789abcdef", layout).is_none());
        cleanup(&path);
    }

    #[test]
    fn v2_checkpoint_upserts_only_new_frames_and_meta() {
        let path = temp_db("v2checkpoint");
        let mut cache = StoryboardCache::open(&path, DEFAULT_BUDGET_BYTES).unwrap();
        let layout = layout(10);
        let meta1 = StoredMeta {
            blocks: vec![(0, 5000, true)],
            keyframes: vec![0, 5000],
            keyframes_complete: false,
            keyframes_scanned_to_ms: 5000,
            dense_scanned_to_ms: 0,
        };
        let f1 = frame(1);
        let first = [(1usize, &f1)];
        cache
            .checkpoint_v2("0123456789abcdef", layout, (64, 36), &first, &[], &meta1)
            .unwrap();
        // Second checkpoint adds one dense slot + one sparse keyframe, updates meta.
        let meta2 = StoredMeta {
            keyframes_complete: true,
            keyframes_scanned_to_ms: 10000,
            ..meta1.clone()
        };
        let f4 = frame(4);
        let more = [(4usize, &f4)];
        let kf8 = frame(8);
        let kf = [(5000u64, &kf8)];
        cache
            .checkpoint_v2("0123456789abcdef", layout, (64, 36), &more, &kf, &meta2)
            .unwrap();
        let loaded = cache.load_v2("0123456789abcdef", layout).expect("v2");
        assert!(loaded.meta.keyframes_complete);
        assert_eq!(loaded.meta.keyframes_scanned_to_ms, 10000);
        assert!(loaded.dense_frames[1].is_some());
        assert!(loaded.dense_frames[4].is_some());
        assert_eq!(loaded.keyframes.len(), 1);
        assert_eq!(loaded.keyframes[0].0, 5000);
        cleanup(&path);
    }

    #[test]
    fn v2_rejects_legacy_without_meta() {
        let path = temp_db("v2legacy");
        let mut cache = StoryboardCache::open(&path, DEFAULT_BUDGET_BYTES).unwrap();
        let layout = layout(4);
        cache.store("aaaaaaaaaaaaaaaa", layout, (64, 36), &complete(4, 3)).unwrap();
        assert!(cache.load_v2("aaaaaaaaaaaaaaaa", layout).is_none()); // removed as stale
        assert!(cache.load("aaaaaaaaaaaaaaaa", layout).is_none());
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
