//! Tests for `src/cache`.
use super::*;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("vidcraft-cache-{}-{name}", std::process::id()));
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
