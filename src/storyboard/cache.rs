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

use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};

use super::types::Frame;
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

/// One storyboard read back from the cache (whole grid; tests only).
#[cfg(test)]
pub struct CachedStoryboard {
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

    /// Load the keyframe grid of `key`, validated against `layout`.
    ///
    /// Entries without the metadata row (the old dense model) are stale and
    /// are removed. Whole-grid read kept for tests of the validation rules;
    /// the app restores lazily via [`Self::load_meta`] + [`Self::load_frame`].
    #[cfg(test)]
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
            thumb: (thumb_w as usize, thumb_h as usize),
            keyframes,
            meta,
        })
    }

    /// Metadata of a cached entry validated against `layout`, plus its
    /// thumbnail size - without reading any JPEG (lazy window restore).
    /// `None` when there is no valid entry.
    pub fn load_meta(&self, key: &str, layout: Layout) -> Option<(StoredMeta, (usize, usize))> {
        if !is_valid_key(key) {
            return None;
        }
        let metadata = self.metadata(key).ok()??;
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
            return None;
        }
        let meta = self.meta(key).ok()??;
        let _ = self.touch(key);
        Some((meta, (thumb_w as usize, thumb_h as usize)))
    }

    /// One keyframe JPEG by PTS (the lazy RAM window asks for these).
    pub fn load_frame(&self, key: &str, pts_ms: u64) -> Option<Frame> {
        if !is_valid_key(key) {
            return None;
        }
        let jpeg: Vec<u8> = self
            .conn
            .query_row(
                "SELECT jpeg FROM storyboard_keyframes
                 WHERE key = ?1 AND pts_ms = ?2 AND length(jpeg) <= ?3",
                params![key, pts_ms as i64, MAX_FRAME_BYTES],
                |row| row.get(0),
            )
            .optional()
            .ok()??;
        is_jpeg(&jpeg).then_some(Frame { data: jpeg })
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

    #[cfg(test)]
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
#[path = "../tests/storyboard/cache.rs"]
mod tests;
