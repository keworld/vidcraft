//! Media folder scanning (port of `FolderScanner`): iterative traversal,
//! hidden entries and symlinks skipped, media extensions only, collated
//! sort, optional cancellation.

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

use super::media_types;

/// One scanned media file: absolute path and display title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanItem {
    pub path: String,
    pub title: String,
}

/// Why a scan stopped early.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanError {
    Io(String),
    Cancelled,
}

/// Case-insensitive natural comparison with numeric runs compared by value
/// (the std-only approximation of `QCollator` numeric mode).
pub fn natural_cmp(left: &str, right: &str) -> Ordering {
    let left: Vec<char> = left.to_lowercase().chars().collect();
    let right: Vec<char> = right.to_lowercase().chars().collect();
    let (mut i, mut j) = (0, 0);
    while i < left.len() && j < right.len() {
        if left[i].is_ascii_digit() && right[j].is_ascii_digit() {
            let left_start = i;
            while i < left.len() && left[i].is_ascii_digit() {
                i += 1;
            }
            let right_start = j;
            while j < right.len() && right[j].is_ascii_digit() {
                j += 1;
            }
            let left_digits = trim_zeros(&left[left_start..i]);
            let right_digits = trim_zeros(&right[right_start..j]);
            let ordering = left_digits
                .len()
                .cmp(&right_digits.len())
                .then_with(|| left_digits.cmp(right_digits));
            if ordering != Ordering::Equal {
                return ordering;
            }
        } else {
            let ordering = left[i].cmp(&right[j]);
            if ordering != Ordering::Equal {
                return ordering;
            }
            i += 1;
            j += 1;
        }
    }
    (left.len() - i).cmp(&(right.len() - j))
}

fn trim_zeros(digits: &[char]) -> &[char] {
    let start = digits
        .iter()
        .position(|digit| *digit != '0')
        .unwrap_or(digits.len());
    &digits[start..]
}

fn cancelled(token: &AtomicBool) -> bool {
    token.load(AtomicOrdering::Relaxed)
}

/// Scan `folder_path` for media files, recursing when `recursive`.
pub fn scan(
    folder_path: &str,
    recursive: bool,
    cancellation: &AtomicBool,
) -> Result<Vec<ScanItem>, ScanError> {
    let root = Path::new(folder_path);
    match fs::metadata(root) {
        Ok(metadata) if metadata.is_dir() => {}
        _ => {
            return Err(ScanError::Io(format!(
                "Cannot read media folder '{folder_path}'"
            )))
        }
    }

    let mut files: Vec<PathBuf> = Vec::new();
    let mut pending: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        if cancelled(cancellation) {
            return Err(ScanError::Cancelled);
        }
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if cancelled(cancellation) {
                return Err(ScanError::Cancelled);
            }
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(_) => continue,
            };
            if file_type.is_symlink() || is_hidden(&entry.path()) {
                continue;
            }
            if file_type.is_dir() {
                if recursive {
                    pending.push(entry.path());
                }
            } else if file_type.is_file()
                && media_types::is_supported_file(&entry.file_name().to_string_lossy())
            {
                files.push(entry.path());
            }
        }
    }

    files.sort_by(|left, right| {
        let left_name = left.file_name().unwrap_or_default().to_string_lossy();
        let right_name = right.file_name().unwrap_or_default().to_string_lossy();
        natural_cmp(&left_name, &right_name).then_with(|| left.cmp(right))
    });

    let mut result = Vec::with_capacity(files.len());
    for file in files {
        if cancelled(cancellation) {
            return Err(ScanError::Cancelled);
        }
        let title = file
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| file.to_string_lossy().into_owned());
        result.push(ScanItem {
            path: file.to_string_lossy().into_owned(),
            title,
        });
    }
    Ok(result)
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with('.'))
}

#[cfg(test)]
mod tests {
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
}
