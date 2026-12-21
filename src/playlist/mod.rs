//! Playlist model (port of `PlaylistModel`): stable monotonic item ids,
//! current item tracking, insert/remove/move/replace/sort operations.
//!
//! Playback follows the visible order: sorting reorders the items in place
//! and the current item is tracked by its stable id.

pub mod io;
pub mod order;

use std::path::Path;

use crate::library::folder_scan::natural_cmp;

/// One playlist entry.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlaylistItem {
    pub id: u64,
    pub path: String,
    pub title: String,
    pub duration: Option<f64>,
    /// Separate audio stream URL for DASH formats.
    pub audio_url: String,
    /// Original watch URL; enables one bounded re-resolve retry.
    pub source_url: String,
}

impl PlaylistItem {
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            ..Self::default()
        }
    }
}

/// Sort keys of the playlist panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortMode {
    Name,
    Size,
    Creation,
}

/// The playlist: ordered items plus the current id.
#[derive(Debug, Default)]
pub struct Playlist {
    items: Vec<PlaylistItem>,
    current_index: Option<usize>,
    current_id: u64,
    next_id: u64,
    /// Bumped on every content change (insert/remove/move/sort): UI caches
    /// key on it instead of rebuilding per frame.
    revision: u64,
    /// Absolute path of every item: one file appears once, and the check is
    /// O(1) per item instead of a scan with per-item normalization.
    paths: std::collections::HashSet<String>,
}

impl Playlist {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            ..Self::default()
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn items(&self) -> &[PlaylistItem] {
        &self.items
    }

    /// Content revision: changes whenever items are inserted, removed,
    /// moved or sorted.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn item_at(&self, index: usize) -> Option<&PlaylistItem> {
        self.items.get(index)
    }

    pub fn index_of_id(&self, id: u64) -> Option<usize> {
        self.items.iter().position(|item| item.id == id)
    }

    /// First item pointing at `path` (compared as absolute paths).
    pub fn index_of_path(&self, path: &str) -> Option<usize> {
        let wanted = absolute_path(path);
        if !self.paths.contains(&wanted) {
            return None;
        }
        self.items
            .iter()
            .position(|item| absolute_path(&item.path) == wanted)
    }

    pub fn current_index(&self) -> Option<usize> {
        self.current_index
    }

    /// The current index in the source's `-1 = none` convention.
    pub fn current_index_i32(&self) -> i32 {
        self.current_index.map_or(-1, |index| index as i32)
    }

    pub fn current_id(&self) -> u64 {
        self.current_id
    }

    pub fn current_item(&self) -> Option<&PlaylistItem> {
        self.current_index.and_then(|index| self.items.get(index))
    }

    /// Select `index` (`None` clears the selection).
    pub fn set_current_index(&mut self, index: Option<usize>) -> bool {
        if index.is_some_and(|index| index >= self.items.len()) {
            return false;
        }
        self.set_current_index_internal(index);
        true
    }

    /// Append one item; returns its allocated id.
    pub fn append_item(
        &mut self,
        path: &str,
        title: &str,
        duration: Option<f64>,
    ) -> Option<u64> {
        let item = PlaylistItem {
            path: path.to_string(),
            title: title.to_string(),
            duration,
            ..PlaylistItem::default()
        };
        if self.paths.contains(&absolute_path(path)) {
            // One item per file: opening it again never duplicates it.
            return None;
        }
        let row = self.items.len();
        if !self.insert_items(row, vec![item]) {
            return None;
        }
        Some(self.items[row].id)
    }

    /// Insert normalized items at `row`.
    pub fn insert_items(&mut self, row: usize, items: Vec<PlaylistItem>) -> bool {
        if row > self.items.len() || items.is_empty() {
            return false;
        }
        if items.iter().any(|item| item.path.is_empty()) {
            return false;
        }
        // One item per file: skip paths already in the playlist and repeated
        // paths inside this batch (m3u files and multi-file opens can repeat).
        // The playlist index makes the check O(1) per item.
        let mut batch: std::collections::HashSet<String> = std::collections::HashSet::new();
        let items: Vec<PlaylistItem> = items
            .into_iter()
            .filter(|item| {
                let key = absolute_path(&item.path);
                !self.paths.contains(&key) && batch.insert(key)
            })
            .collect();
        if items.is_empty() {
            return false;
        }
        let mut assigned: Vec<u64> = Vec::new();
        let mut normalized = Vec::with_capacity(items.len());
        for item in items {
            let mut item = self.normalize_item(item);
            while item.id == 0 || assigned.contains(&item.id) {
                item.id = self.allocate_id();
            }
            assigned.push(item.id);
            normalized.push(item);
        }
        let inserted = normalized.len();
        for (offset, item) in normalized.into_iter().enumerate() {
            self.paths.insert(absolute_path(&item.path));
            self.items.insert(row + offset, item);
        }
        if self.current_index.is_some_and(|current| current >= row) {
            self.set_current_index_internal(Some(self.current_index.unwrap() + inserted));
        }
        self.bump_revision();
        true
    }

    /// Remove `count` items starting at `row`, keeping the current item
    /// tracked like `PlaylistModel::removeRows`.
    pub fn remove_rows(&mut self, row: usize, count: usize) -> bool {
        if count == 0 || row + count > self.items.len() {
            return false;
        }
        let old_current = self.current_index;
        for item in self.items.drain(row..row + count) {
            self.paths.remove(&absolute_path(&item.path));
        }
        match old_current {
            None => {}
            Some(current) if current < row => {}
            Some(current) if current >= row + count => {
                self.set_current_index_internal(Some(current - count));
            }
            Some(_) if self.items.is_empty() => self.set_current_index_internal(None),
            Some(_) => {
                let index = row.min(self.items.len().saturating_sub(1));
                self.set_current_index_internal(Some(index));
            }
        }
        self.bump_revision();
        true
    }

    /// Move `count` items starting at `source_row` before `destination_child`
    /// (same semantics as `QAbstractItemModel::moveRows`).
    pub fn move_rows(&mut self, source_row: usize, count: usize, destination_child: usize) -> bool {
        let size = self.items.len();
        if count == 0
            || source_row + count > size
            || destination_child > size
            || (destination_child >= source_row && destination_child <= source_row + count)
        {
            return false;
        }
        let current = self.current_index;
        let moving: Vec<PlaylistItem> = self
            .items
            .drain(source_row..source_row + count)
            .collect();
        let insertion = if destination_child > source_row {
            destination_child - count
        } else {
            destination_child
        };
        for (offset, item) in moving.into_iter().enumerate() {
            self.items.insert(insertion + offset, item);
        }
        match current {
            Some(current) if current >= source_row && current < source_row + count => {
                self.set_current_index_internal(Some(insertion + current - source_row));
            }
            Some(current) if destination_child < current && current < source_row => {
                self.set_current_index_internal(Some(current + count));
            }
            Some(current) if source_row + count <= current && current < destination_child => {
                self.set_current_index_internal(Some(current - count));
            }
            _ => {}
        }
        self.bump_revision();
        true
    }

    /// Replace every item; the current item follows `current_path` when it is
    /// still present, else the first item.
    pub fn replace_items(&mut self, items: Vec<PlaylistItem>, current_path: &str) -> bool {
        if items.iter().any(|item| item.path.is_empty()) {
            return false;
        }
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let items = unique_by_path(items, &mut seen);
        let mut normalized = Vec::with_capacity(items.len());
        let mut assigned: Vec<u64> = Vec::new();
        for item in items {
            let mut item = self.normalize_item(item);
            if assigned.contains(&item.id) {
                item.id = self.allocate_id();
            }
            assigned.push(item.id);
            normalized.push(item);
        }
        let current_absolute = if current_path.is_empty() {
            String::new()
        } else {
            absolute_path(current_path)
        };
        let mut new_current = normalized.iter().position(|item| {
            !current_absolute.is_empty() && absolute_path(&item.path) == current_absolute
        });
        if new_current.is_none() && !normalized.is_empty() {
            new_current = Some(0);
        }
        if !self.items.is_empty() {
            self.remove_rows(0, self.items.len());
        }
        if !normalized.is_empty() && !self.insert_items(0, normalized) {
            return false;
        }
        self.set_current_index_internal(new_current);
        true
    }

    /// Stable sort by `mode`; the current item stays current by id.
    pub fn sort_items(&mut self, mode: SortMode, ascending: bool) -> bool {
        if self.items.len() < 2 {
            return true;
        }
        let old_ids: Vec<u64> = self.items.iter().map(|item| item.id).collect();
        // Stat (size/creation) is a syscall: compute each key once instead of
        // once per comparison.
        let mut decorated: Vec<(SortKey, PlaylistItem)> = std::mem::take(&mut self.items)
            .into_iter()
            .map(|item| (SortKey::for_item(&item, mode), item))
            .collect();
        decorated.sort_by(|(left_key, left), (right_key, right)| {
            let comparison =
                left_key.cmp(right_key).then_with(|| natural_cmp(&left.title, &right.title));
            if ascending {
                comparison
            } else {
                comparison.reverse()
            }
        });
        let sorted: Vec<PlaylistItem> = decorated.into_iter().map(|(_, item)| item).collect();
        let unchanged = sorted.iter().map(|item| item.id).eq(old_ids);
        self.items = sorted;
        if !unchanged {
            self.bump_revision();
            if self.current_id != 0 {
                let index = self.index_of_id(self.current_id);
                self.set_current_index_internal(index);
            }
        }
        true
    }

    pub fn clear(&mut self) {
        if !self.items.is_empty() {
            self.remove_rows(0, self.items.len());
        }
    }

    fn allocate_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn normalize_item(&mut self, item: PlaylistItem) -> PlaylistItem {
        let mut item = item;
        if item.id == 0 || self.index_of_id(item.id).is_some() {
            item.id = self.allocate_id();
        }
        if item.title.is_empty() {
            item.title = Path::new(&item.path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| item.path.clone());
        }
        if item.duration.is_some_and(|duration| !duration.is_finite() || duration < 0.0) {
            item.duration = None;
        }
        item
    }

    fn set_current_index_internal(&mut self, index: Option<usize>) {
        let id = index.and_then(|index| self.items.get(index)).map_or(0, |item| item.id);
        if self.current_index == index && self.current_id == id {
            return;
        }
        self.current_index = index;
        self.current_id = id;
    }
}

/// Absolute path without resolving symlinks.
pub fn absolute_path(path: &str) -> String {
    std::path::absolute(Path::new(path))
        .unwrap_or_else(|_| std::path::PathBuf::from(path))
        .to_string_lossy()
        .into_owned()
}

/// Keep the first item per absolute path, skipping paths already in `seen`
/// and recording the kept ones there. One item per file, ever.
fn unique_by_path(
    items: Vec<PlaylistItem>,
    seen: &mut std::collections::HashSet<String>,
) -> Vec<PlaylistItem> {
    let mut unique = Vec::new();
    for item in items {
        if item.path.is_empty() {
            continue;
        }
        if seen.insert(absolute_path(&item.path)) {
            unique.push(item);
        }
    }
    unique
}

/// Precomputed sort key: the expensive part (a lowercased title or a stat)
/// is computed once per item, never inside the comparator.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum SortKey {
    Name(String),
    Size(u64),
    Creation(std::time::SystemTime),
}

impl SortKey {
    fn for_item(item: &PlaylistItem, mode: SortMode) -> Self {
        match mode {
            SortMode::Name => Self::Name(item.title.to_lowercase()),
            SortMode::Size => Self::Size(file_size(&item.path)),
            SortMode::Creation => Self::Creation(file_creation(&item.path)),
        }
    }
}

fn file_size(path: &str) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

fn file_creation(path: &str) -> std::time::SystemTime {
    let Ok(meta) = std::fs::metadata(path) else {
        return std::time::SystemTime::UNIX_EPOCH;
    };
    meta.created()
        .or_else(|_| meta.modified())
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str) -> PlaylistItem {
        PlaylistItem::new(path)
    }

    #[test]
    fn revision_tracks_content_changes() {
        let mut playlist = Playlist::new();
        let start = playlist.revision();
        playlist.append_item("/media/a.mp4", "", None);
        assert!(playlist.revision() > start);
        let after_append = playlist.revision();
        // A sort that changes nothing does not invalidate caches.
        playlist.sort_items(SortMode::Name, true);
        assert_eq!(playlist.revision(), after_append);
        playlist.append_item("/media/b.mp4", "", None);
        playlist.move_rows(0, 1, 2);
        assert!(playlist.revision() > after_append);
    }

    #[test]
    fn ids_are_stable_and_titles_normalized() {
        let mut playlist = Playlist::new();
        let first = playlist.append_item("/media/clip.mkv", "", None).unwrap();
        let second = playlist.append_item("/media/other.mp4", "Other", None).unwrap();
        assert_ne!(first, second);
        assert_eq!(playlist.item_at(0).unwrap().title, "clip.mkv");
        assert_eq!(playlist.item_at(1).unwrap().title, "Other");
        assert_eq!(playlist.index_of_id(second), Some(1));
    }

    #[test]
    #[ignore] // manual probe: append cost of the duplicate check
    fn probe_append_10k() {
        let mut playlist = Playlist::new();
        let start = std::time::Instant::now();
        for i in 0..10_000 {
            playlist.append_item(&format!("/tmp/v{i}.mp4"), "", None);
        }
        eprintln!("append 10k unique paths: {:?} (len {})", start.elapsed(), playlist.len());
        let start = std::time::Instant::now();
        for i in 0..10_000 {
            assert!(playlist.append_item(&format!("/tmp/v{i}.mp4"), "", None).is_none());
        }
        eprintln!("append 10k duplicates: {:?}", start.elapsed());
    }

    #[test]
    fn one_item_per_file() {
        let mut playlist = Playlist::new();
        assert!(playlist.append_item("/media/a.mp4", "", None).is_some());
        // The same file is never added twice (exact or relative spelling).
        assert!(playlist.append_item("/media/a.mp4", "", None).is_none());
        assert_eq!(playlist.len(), 1);
        // A batch with repeated paths keeps only the first occurrence.
        assert!(playlist.insert_items(
            0,
            vec![item("/media/b.mp4"), item("/media/b.mp4"), item("/media/c.mp4")]
        ));
        assert_eq!(playlist.len(), 3);
        let paths: Vec<&str> = playlist.items().iter().map(|item| item.path.as_str()).collect();
        assert_eq!(paths, vec!["/media/b.mp4", "/media/c.mp4", "/media/a.mp4"]);
        // Replacing with duplicates dedupes too.
        assert!(playlist.replace_items(vec![item("/x.mp4"), item("/x.mp4")], ""));
        assert_eq!(playlist.len(), 1);
        assert_eq!(playlist.index_of_path("/x.mp4"), Some(0));
    }

    #[test]
    fn path_index_follows_removals_and_replacement() {
        let mut playlist = Playlist::new();
        assert!(playlist.append_item("/m/a.mp4", "", None).is_some());
        assert!(playlist.append_item("/m/b.mp4", "", None).is_some());
        // Removing frees the path for a later add.
        playlist.remove_rows(0, 1);
        assert!(playlist.append_item("/m/a.mp4", "", None).is_some());
        // Replacement rebuilds the index: old paths are gone, new ones block.
        assert!(playlist.replace_items(vec![item("/m/c.mp4")], ""));
        assert_eq!(playlist.index_of_path("/m/c.mp4"), Some(0));
        assert!(playlist.append_item("/m/c.mp4", "", None).is_none());
        assert!(playlist.append_item("/m/a.mp4", "", None).is_some());
    }

    #[test]
    fn relative_and_absolute_spellings_are_the_same_file() {
        let mut playlist = Playlist::new();
        let absolute = absolute_path("media/clip.mp4");
        assert!(playlist.append_item("media/clip.mp4", "", None).is_some());
        assert!(playlist.append_item(&absolute, "", None).is_none());
        assert_eq!(playlist.len(), 1);
        assert_eq!(playlist.index_of_path(&absolute), Some(0));
    }

    #[test]
    fn current_follows_inserts_and_removals() {
        let mut playlist = Playlist::new();
        for index in 0..4 {
            playlist.append_item(&format!("/m/{index}.mp4"), "", None);
        }
        playlist.set_current_index(Some(2));
        let current_id = playlist.current_id();
        playlist.insert_items(0, vec![item("/m/new.mp4")]);
        assert_eq!(playlist.current_index(), Some(3));
        playlist.remove_rows(0, 1);
        assert_eq!(playlist.current_index(), Some(2));
        assert_eq!(playlist.current_id(), current_id);
        playlist.remove_rows(2, 1);
        assert_eq!(playlist.current_index(), Some(2));
        playlist.remove_rows(0, playlist.len());
        assert_eq!(playlist.current_index(), None);
        assert_eq!(playlist.current_id(), 0);
    }

    #[test]
    fn move_rows_keeps_current_tracked() {
        let mut playlist = Playlist::new();
        for index in 0..5 {
            playlist.append_item(&format!("/m/{index}.mp4"), "", None);
        }
        playlist.set_current_index(Some(1));
        let current_id = playlist.current_id();
        assert!(playlist.move_rows(3, 1, 0));
        assert_eq!(playlist.index_of_id(current_id), Some(2));
        // Dropping onto itself is rejected.
        assert!(!playlist.move_rows(1, 1, 2));
    }

    #[test]
    fn sort_reorders_and_keeps_current_by_id() {
        let mut playlist = Playlist::new();
        playlist.append_item("/m/b.mp4", "b", None);
        playlist.append_item("/m/a.mp4", "a", None);
        playlist.append_item("/m/c.mp4", "c", None);
        playlist.set_current_index(Some(0));
        let current_id = playlist.current_id();
        assert!(playlist.sort_items(SortMode::Name, true));
        let titles: Vec<&str> = playlist.items().iter().map(|item| item.title.as_str()).collect();
        assert_eq!(titles, ["a", "b", "c"]);
        assert_eq!(playlist.current_id(), current_id);
        assert_eq!(playlist.current_index(), Some(1));
    }

    #[test]
    fn replace_items_selects_matching_path() {
        let mut playlist = Playlist::new();
        playlist.append_item("/m/old.mp4", "", None);
        let path = "/m/keep.mp4";
        assert!(playlist.replace_items(
            vec![item("/m/first.mp4"), item(path), item("/m/last.mp4")],
            path
        ));
        assert_eq!(playlist.len(), 3);
        assert_eq!(playlist.current_index(), Some(1));
        assert!(!playlist.replace_items(vec![item("")], ""));
    }

    #[test]
    fn duplicate_ids_get_new_ones() {
        let mut playlist = Playlist::new();
        let id = playlist.append_item("/m/a.mp4", "", None).unwrap();
        let dup = PlaylistItem { id, ..item("/m/b.mp4") };
        playlist.insert_items(1, vec![dup]);
        assert_ne!(playlist.item_at(1).unwrap().id, id);
    }
}
