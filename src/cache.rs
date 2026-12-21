//! Unified on-disk cache database (SQLite).
//!
//! Every VidCraft cache lives in one file,
//! `$XDG_CACHE_HOME/VidCraft/cache.db` (fallback `~/.cache/VidCraft/cache.db`):
//! storyboards, their JPEG frames, and the preview thumbnails. Each feature
//! owns its tables; the schema version is shared.
//!
//! The directory is private (0700) and the database 0600. Older layouts
//! (`storyboard.db`, the `previews/` folder) are migrated in place when the
//! default database is first opened.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection};

/// Bump for incompatible schema changes. Additive tables are upgraded in
/// place; only a database from a NEWER version is discarded (it is a cache).
pub const FORMAT_VERSION: i64 = 2;
/// File name of the unified cache.
pub const FILE_NAME: &str = "cache.db";

/// `$XDG_CACHE_HOME/VidCraft` (fallback `~/.cache/VidCraft`).
pub fn default_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
    Some(base.join("VidCraft"))
}

/// Path of the unified database.
pub fn default_path() -> Option<PathBuf> {
    Some(default_dir()?.join(FILE_NAME))
}

/// Open the app's cache database, migrating the old per-feature layout first.
/// `None` (with a log line) when it cannot be opened: playback must never
/// depend on the cache.
pub fn open_default() -> Option<Connection> {
    let dir = default_dir()?;
    let path = migrate_storyboard_db(&dir);
    match open(&path) {
        Ok(conn) => {
            import_legacy_previews(&conn, &dir);
            Some(conn)
        }
        Err(error) => {
            eprintln!("vidcraft: cache disabled: {error}");
            None
        }
    }
}

/// Open (creating if needed) a cache database at `path`.
pub fn open(path: &Path) -> Result<Connection, String> {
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
    init_schema(&conn)?;
    Ok(conn)
}

fn init_schema(conn: &Connection) -> Result<(), String> {
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|error| format!("user_version: {error}"))?;
    if version > FORMAT_VERSION {
        // Written by a newer app: not readable here. It is a cache.
        conn.execute_batch(
            "DROP TABLE IF EXISTS frames;
             DROP TABLE IF EXISTS storyboards;
             DROP TABLE IF EXISTS previews;",
        )
        .map_err(|error| format!("drop newer cache: {error}"))?;
        conn.pragma_update(None, "user_version", 0)
            .map_err(|error| format!("reset user_version: {error}"))?;
    }
    // Additive: an older database only gains the missing tables, its data
    // (storyboards, previews) is kept.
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
            ON storyboards(last_used);
        CREATE TABLE IF NOT EXISTS previews (
            key TEXT PRIMARY KEY,
            jpeg BLOB NOT NULL,
            last_used INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS previews_last_used
            ON previews(last_used);
        CREATE TABLE IF NOT EXISTS storyboard_meta (
            key TEXT PRIMARY KEY REFERENCES storyboards(key) ON DELETE CASCADE,
            blocks TEXT NOT NULL,
            keyframes TEXT NOT NULL,
            keyframes_complete INTEGER NOT NULL,
            keyframes_scanned_to_ms INTEGER NOT NULL,
            dense_scanned_to_ms INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS storyboard_keyframes (
            key TEXT NOT NULL REFERENCES storyboards(key) ON DELETE CASCADE,
            pts_ms INTEGER NOT NULL,
            jpeg BLOB NOT NULL,
            PRIMARY KEY (key, pts_ms)
        ) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS storyboard_keyframes_key
            ON storyboard_keyframes(key);
        -- Storyboards in use right now: eviction never removes a pinned key.
        CREATE TABLE IF NOT EXISTS storyboard_pins (
            key TEXT PRIMARY KEY,
            pinned_at INTEGER NOT NULL
        );",
    )
    .map_err(|error| format!("create schema: {error}"))?;
    conn.pragma_update(None, "user_version", FORMAT_VERSION)
        .map_err(|error| format!("set user_version: {error}"))
}

/// The unified database path in `dir`, renaming the old storyboard-only
/// database (keeping its contents) when needed.
fn migrate_storyboard_db(dir: &Path) -> PathBuf {
    let path = dir.join(FILE_NAME);
    let legacy = dir.join("storyboard.db");
    if !path.exists() && legacy.exists() {
        if let Err(error) = std::fs::rename(&legacy, &path) {
            eprintln!(
                "vidcraft: cannot move {} to {}: {error}",
                legacy.display(),
                path.display()
            );
        }
    }
    path
}

/// Move the old `previews/` JPEG folder into the unified database, then
/// remove it (the user asked for a single store). Idempotent; a failed
/// import leaves the folder alone.
fn import_legacy_previews(conn: &Connection, dir: &Path) {
    let previews = dir.join("previews");
    if !previews.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(&previews) else {
        return;
    };
    let now = now_ms();
    let mut imported = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("jpg") {
            continue;
        }
        let Some(key) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if !is_hex_key(key) {
            continue;
        }
        let Ok(jpeg) = std::fs::read(&path) else {
            continue;
        };
        if conn
            .execute(
                "INSERT OR IGNORE INTO previews (key, jpeg, last_used) VALUES (?1, ?2, ?3)",
                params![key, jpeg, now],
            )
            .is_ok()
        {
            imported += 1;
        }
    }
    if std::fs::remove_dir_all(&previews).is_ok() {
        eprintln!("vidcraft: moved {imported} previews into the unified cache");
    }
}

/// Cache keys come from `file_id::key_for`: 16 hex digits, never a path.
fn is_hex_key(key: &str) -> bool {
    key.len() == 16 && key.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// The cache holds video content and previews: keep it private to the user.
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

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vidcraft-cache-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_old_storyboard_database_is_renamed_not_lost() {
        let dir = temp_dir("rename");
        let legacy = dir.join("storyboard.db");
        std::fs::write(&legacy, b"old data").unwrap();
        let path = migrate_storyboard_db(&dir);
        assert_eq!(path, dir.join(FILE_NAME));
        assert!(!legacy.exists());
        assert_eq!(std::fs::read(&path).unwrap(), b"old data");
        // Idempotent: a second call keeps the unified database.
        assert_eq!(migrate_storyboard_db(&dir), path);
        assert_eq!(std::fs::read(&path).unwrap(), b"old data");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_older_schema_is_upgraded_without_losing_storyboards() {
        let dir = temp_dir("upgrade");
        let path = dir.join(FILE_NAME);
        {
            // A v1 database: storyboards only.
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE storyboards (
                    key TEXT PRIMARY KEY, fps INTEGER NOT NULL,
                    slot_count INTEGER NOT NULL, duration_ms INTEGER NOT NULL,
                    thumb_w INTEGER NOT NULL, thumb_h INTEGER NOT NULL,
                    bytes INTEGER NOT NULL, last_used INTEGER NOT NULL);
                 CREATE TABLE frames (
                    key TEXT NOT NULL REFERENCES storyboards(key) ON DELETE CASCADE,
                    slot INTEGER NOT NULL, jpeg BLOB NOT NULL,
                    PRIMARY KEY (key, slot)) WITHOUT ROWID;
                 INSERT INTO storyboards VALUES ('0123456789abcdef', 30, 10, 1000, 64, 36, 6, 1);
                 PRAGMA user_version = 1;",
            )
            .unwrap();
        }
        let conn = open(&path).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, FORMAT_VERSION);
        let kept: i64 = conn
            .query_row("SELECT COUNT(*) FROM storyboards", [], |row| row.get(0))
            .unwrap();
        assert_eq!(kept, 1, "the upgrade must keep the storyboards");
        // The previews table now exists.
        conn.execute(
            "INSERT INTO previews (key, jpeg, last_used) VALUES ('k', x'0102', 0)",
            [],
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_old_previews_folder_is_imported_and_removed() {
        let dir = temp_dir("previews");
        let previews = dir.join("previews");
        std::fs::create_dir_all(&previews).unwrap();
        std::fs::write(
            previews.join("0123456789abcdef.jpg"),
            [0xff, 0xd8, 1, 2, 0xff, 0xd9],
        )
        .unwrap();
        std::fs::write(previews.join("notes.txt"), b"junk").unwrap();
        let conn = open(&dir.join(FILE_NAME)).unwrap();
        import_legacy_previews(&conn, &dir);
        assert!(!previews.exists(), "the old folder is removed");
        let stored: Vec<u8> = conn
            .query_row(
                "SELECT jpeg FROM previews WHERE key = '0123456789abcdef'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored, vec![0xff, 0xd8, 1, 2, 0xff, 0xd9]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
