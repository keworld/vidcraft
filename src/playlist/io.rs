//! m3u/m3u8 playlist IO (port of `PlaylistIO`): `#EXTINF` entries, URL
//! paths kept as-is, filesystem paths written relative to the playlist.

use std::fs;
use std::path::{Component, Path, PathBuf};

use super::{absolute_path, PlaylistItem};

/// Network URLs are not filesystem paths and are never resolved against the
/// playlist directory.
fn is_url_path(path: &str) -> bool {
    match path.split_once(':') {
        Some((scheme, _)) if !scheme.is_empty() => {
            let valid = scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
            valid && !scheme.eq_ignore_ascii_case("file")
        }
        _ => false,
    }
}

fn check_extension(file_path: &str) -> Result<(), String> {
    let supported = Path::new(file_path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("m3u") || extension.eq_ignore_ascii_case("m3u8")
        });
    if file_path.is_empty() || !supported {
        return Err("playlist must have an .m3u or .m3u8 extension".to_string());
    }
    Ok(())
}

/// Lexical path cleanup (`.` removed, `..` folded) like `QDir::cleanPath`.
fn clean_path(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !result.pop() {
                    result.push("..");
                }
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

/// `target` expressed relative to `base` (both made absolute first).
fn relative_path(base: &Path, target: &Path) -> String {
    let base = clean_path(&std::path::absolute(base).unwrap_or_else(|_| base.to_path_buf()));
    let target = clean_path(target);
    let base_components: Vec<Component> = base.components().collect();
    let target_components: Vec<Component> = target.components().collect();
    let common = base_components
        .iter()
        .zip(target_components.iter())
        .take_while(|(left, right)| left == right)
        .count();
    let mut result = PathBuf::new();
    for _ in common..base_components.len() {
        result.push("..");
    }
    for component in &target_components[common..] {
        result.push(component.as_os_str());
    }
    result.to_string_lossy().into_owned()
}

/// Read an m3u/m3u8 playlist.
pub fn read(file_path: &str) -> Result<Vec<PlaylistItem>, String> {
    check_extension(file_path)?;
    let content = fs::read_to_string(file_path)
        .map_err(|error| format!("Cannot open playlist '{file_path}': {error}"))?;
    let base = Path::new(file_path).parent().unwrap_or(Path::new(""));
    let mut items = Vec::new();
    let mut pending_title = String::new();
    let mut pending_duration: Option<f64> = None;
    for line in content.lines() {
        let normalized = line.trim();
        if normalized.is_empty() {
            continue;
        }
        if normalized
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("#EXTINF:"))
        {
            if let Some(comma) = normalized.find(',') {
                let duration = normalized
                    .get(8..comma)
                    .and_then(|value| value.trim().parse::<f64>().ok())
                    .filter(|duration| duration.is_finite() && *duration >= 0.0);
                pending_duration = duration;
                pending_title = normalized[comma + 1..].to_string();
            }
            continue;
        }
        if normalized.starts_with('#') {
            continue;
        }
        let path = if is_url_path(normalized) {
            normalized.to_string()
        } else if Path::new(normalized).is_absolute() {
            clean_path(Path::new(normalized)).to_string_lossy().into_owned()
        } else {
            clean_path(&base.join(normalized)).to_string_lossy().into_owned()
        };
        items.push(PlaylistItem {
            path,
            title: std::mem::take(&mut pending_title),
            duration: pending_duration.take(),
            ..PlaylistItem::default()
        });
    }
    Ok(items)
}

/// Write an m3u/m3u8 playlist. Filesystem paths are stored relative to the
/// playlist file; the file is replaced atomically through a temporary file.
pub fn write(file_path: &str, items: &[PlaylistItem]) -> Result<(), String> {
    check_extension(file_path)?;
    for item in items {
        if item.path.is_empty()
            || item.path.contains(['\n', '\r'])
            || item.title.contains(['\n', '\r'])
        {
            return Err("playlist contains an empty path or multiline path/title".to_string());
        }
    }
    let mut content = String::from("#EXTM3U\n");
    let base = Path::new(file_path).parent().unwrap_or(Path::new(""));
    for item in items {
        if let Some(duration) = item.duration.filter(|value| value.is_finite() && *value >= 0.0) {
            content.push_str(&format!("#EXTINF:{duration:.3},{}\n", item.title));
        }
        if is_url_path(&item.path) {
            content.push_str(&item.path);
        } else {
            content.push_str(&relative_path(base, Path::new(&absolute_path(&item.path))));
        }
        content.push('\n');
    }
    let temporary = format!("{file_path}.tmp");
    fs::write(&temporary, content)
        .and_then(|_| fs::rename(&temporary, file_path))
        .map_err(|error| format!("Failed writing playlist '{file_path}': {error}"))
}

#[cfg(test)]
#[path = "../tests/playlist/io.rs"]
mod tests;
