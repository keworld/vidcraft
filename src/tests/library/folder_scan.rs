//! Tests for `src/library/folder_scan`.
use super::*;
use std::sync::atomic::AtomicBool;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("vidcraft-scan-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn natural_order_sorts_numbers_by_value() {
    assert_eq!(natural_cmp("clip2.mkv", "clip10.mkv"), Ordering::Less);
    assert_eq!(natural_cmp("Clip10.mkv", "clip10.mkv"), Ordering::Equal);
    assert_eq!(natural_cmp("b.mp4", "a.mp4"), Ordering::Greater);
    assert_eq!(natural_cmp("clip010.mkv", "clip10.mkv"), Ordering::Equal);
}

#[test]
fn scans_media_files_and_skips_hidden() {
    let dir = temp_dir("media");
    fs::write(dir.join("b.MKV"), b"x").unwrap();
    fs::write(dir.join("a2.mp4"), b"x").unwrap();
    fs::write(dir.join("a10.mp4"), b"x").unwrap();
    fs::write(dir.join("notes.txt"), b"x").unwrap();
    fs::write(dir.join(".hidden.mp4"), b"x").unwrap();
    let items = scan(&dir.to_string_lossy(), false, &AtomicBool::new(false)).unwrap();
    let titles: Vec<&str> = items.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(titles, ["a2.mp4", "a10.mp4", "b.MKV"]);
    assert!(items.iter().all(|item| Path::new(&item.path).is_absolute()));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn recursion_is_optional() {
    let dir = temp_dir("recursive");
    let nested = dir.join("nested");
    fs::create_dir_all(&nested).unwrap();
    fs::write(dir.join("top.mp4"), b"x").unwrap();
    fs::write(nested.join("deep.mp4"), b"x").unwrap();
    let flat = scan(&dir.to_string_lossy(), false, &AtomicBool::new(false)).unwrap();
    assert_eq!(flat.len(), 1);
    let deep = scan(&dir.to_string_lossy(), true, &AtomicBool::new(false)).unwrap();
    assert_eq!(deep.len(), 2);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn missing_folder_and_cancellation_are_errors() {
    let missing = scan("/definitely/not/a/folder", false, &AtomicBool::new(false));
    assert!(matches!(missing, Err(ScanError::Io(_))));
    let dir = temp_dir("cancel");
    fs::write(dir.join("a.mp4"), b"x").unwrap();
    let cancelled = scan(&dir.to_string_lossy(), false, &AtomicBool::new(true));
    assert_eq!(cancelled, Err(ScanError::Cancelled));
    let _ = fs::remove_dir_all(&dir);
}
