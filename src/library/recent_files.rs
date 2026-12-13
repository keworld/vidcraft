//! Recently opened files (port of `RecentFilesModel`): most recent first,
//! deduplicated, capped at 10, expiring googlevideo URLs dropped and
//! corrupted URL entries recovered.
//!
//! The list is stored in the flat settings store as one newline-separated
//! string under the `recentFiles` key.

use std::path::{Path, PathBuf};

/// Maximum number of remembered files.
pub const CAP: usize = 10;

/// Settings key holding the list.
pub const SETTINGS_KEY: &str = "recentFiles";

/// The recent files list, most recent first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecentFiles {
    paths: Vec<String>,
}

impl RecentFiles {
    /// Load from the stored setting value, recovering corrupted entries and
    /// dropping expiring media URLs.
    pub fn from_setting(value: &str) -> Self {
        let mut paths = Vec::new();
        for raw in value.lines() {
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            let recovered = recover_corrupted_url(raw);
            if is_expiring_media_url(raw) || is_expiring_media_url(&recovered) {
                continue;
            }
            paths.push(recovered);
        }
        Self { paths }
    }

    /// Serialize back to the settings value.
    pub fn to_setting(&self) -> String {
        self.paths.join("\n")
    }

    pub fn paths(&self) -> &[String] {
        &self.paths
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    pub fn path_at(&self, row: usize) -> Option<&str> {
        self.paths.get(row).map(String::as_str)
    }

    /// Remember `path` as the most recent entry. Returns whether the list
    /// changed (expiring URLs and empty paths are ignored).
    pub fn add(&mut self, path: &str) -> bool {
        if path.is_empty() || is_expiring_media_url(path) {
            return false;
        }
        let absolute = if is_url_path(path) {
            path.to_string()
        } else {
            absolute_path(path)
        };
        self.paths.retain(|existing| *existing != absolute);
        self.paths.insert(0, absolute);
        self.paths.truncate(CAP);
        true
    }

    /// Remove every entry. Returns whether the list changed.
    pub fn clear(&mut self) -> bool {
        if self.paths.is_empty() {
            return false;
        }
        self.paths.clear();
        true
    }

    /// Display name of an entry (URL file name or file name).
    pub fn display_name(path: &str) -> String {
        if is_url_path(path) {
            path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path).to_string()
        } else {
            Path::new(path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string())
        }
    }
}

/// Absolute form of a path without resolving symlinks.
pub fn absolute_path(path: &str) -> String {
    std::path::absolute(Path::new(path))
        .unwrap_or_else(|_| PathBuf::from(path))
        .to_string_lossy()
        .into_owned()
}

/// A path with a URL scheme other than `file` (network URLs are not paths).
pub fn is_url_path(path: &str) -> bool {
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

/// Host of a `scheme://host/...` URL, lowercased.
fn url_host(path: &str) -> Option<String> {
    let (_, rest) = path.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    Some(host.to_lowercase())
}

/// YouTube hands out short-lived googlevideo.com stream URLs; keeping them
/// in recent files only produces expired entries.
pub fn is_expiring_media_url(path: &str) -> bool {
    url_host(path).is_some_and(|host| host.ends_with("googlevideo.com"))
}

/// Older builds turned `https://host/path` into `<cwd>/https:/host/path`;
/// recover such entries.
fn recover_corrupted_url(path: &str) -> String {
    if is_url_path(path) {
        return path.to_string();
    }
    for scheme in ["https", "http"] {
        let marker = format!("{scheme}:/");
        let mut search_from = 0;
        while let Some(found) = path[search_from..].find(&marker) {
            let at = search_from + found;
            let boundary = at == 0 || path.as_bytes()[at - 1] == b'/';
            let recovered = format!("{scheme}://{}", &path[at + marker.len()..]);
            if boundary && is_url_path(&recovered) {
                return recovered;
            }
            search_from = at + marker.len();
        }
    }
    path.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_dedupes_and_caps() {
        let mut recent = RecentFiles::default();
        for index in 0..12 {
            recent.add(&format!("/media/file{index}.mp4"));
        }
        assert_eq!(recent.paths().len(), CAP);
        assert!(recent.paths()[0].ends_with("file11.mp4"));
        assert!(recent.add("/media/file11.mp4"));
        assert_eq!(recent.paths().len(), CAP);
        assert_eq!(recent.paths().iter().filter(|p| p.ends_with("file11.mp4")).count(), 1);
        assert!(!recent.add(""));
    }

    #[test]
    fn urls_stay_urls_and_expiring_ones_are_dropped() {
        let mut recent = RecentFiles::default();
        assert!(recent.add("https://www.youtube.com/watch?v=abc"));
        assert_eq!(recent.paths()[0], "https://www.youtube.com/watch?v=abc");
        assert!(!recent.add("https://rr1---sn.googlevideo.com/videoplayback?expire=1"));
        assert_eq!(recent.paths().len(), 1);
    }

    #[test]
    fn corrupted_urls_are_recovered_on_load() {
        let stored = "/home/user/https:/youtube.com/watch?v=1\nhttps://ok.example/video\n";
        let recent = RecentFiles::from_setting(stored);
        assert_eq!(recent.paths()[0], "https://youtube.com/watch?v=1");
        assert_eq!(recent.paths()[1], "https://ok.example/video");
    }

    #[test]
    fn expiring_urls_are_dropped_on_load() {
        let stored = "https://rr1---sn.googlevideo.com/videoplayback\n/media/kept.mp4\n";
        let recent = RecentFiles::from_setting(stored);
        assert_eq!(recent.paths(), ["/media/kept.mp4"]);
    }

    #[test]
    fn roundtrip_and_clear() {
        let mut recent = RecentFiles::default();
        recent.add("/media/a.mp4");
        recent.add("/media/b.mp4");
        let stored = recent.to_setting();
        assert_eq!(RecentFiles::from_setting(&stored), recent);
        assert!(recent.clear());
        assert!(!recent.clear());
        assert!(RecentFiles::from_setting(&stored).paths().len() == 2);
    }

    #[test]
    fn display_names() {
        assert_eq!(RecentFiles::display_name("/media/clip.mkv"), "clip.mkv");
        assert_eq!(
            RecentFiles::display_name("https://host.example/watch?v=1"),
            "watch?v=1"
        );
    }

    #[test]
    fn url_detection() {
        assert!(is_url_path("https://example.com/a"));
        assert!(is_url_path("http://example.com/a"));
        assert!(!is_url_path("file:///tmp/a.mp4"));
        assert!(!is_url_path("/tmp/a.mp4"));
        assert!(!is_url_path("relative/a.mp4"));
    }
}
