//! Playlist model (port of `PlaylistModel`): stable monotonic item ids,
//! current item tracking, insert/remove/move/replace/sort operations.
//!
//! Playback follows the visible order: sorting or shuffling reorders the
//! items in place and the current item is tracked by its stable id.

pub mod io;
pub mod order;

use std::path::Path;

use self::order::Rng;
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
}

/// Sort keys of the playlist panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortMode {
    Name,
    Size,
    Creation,
}

impl SortMode {
    pub fn as_setting(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Size => "size",
            Self::Creation => "creation",
        }
    }

    pub fn from_setting(value: &str) -> Self {
        match value {
            "size" => Self::Size,
            "creation" => Self::Creation,
            _ => Self::Name,
        }
    }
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
        if let Some(current) = self.current_index {
            if current >= row {
                self.set_current_index_internal(Some(current + inserted));
            }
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

    /// Shuffle items in place (Fisher-Yates) so display order and playback
    /// order match; the current item stays current by id.
    pub fn shuffle_items(&mut self, rng: &mut Rng) -> bool {
        self.shuffle_from(0, rng)
    }

    /// Shuffle only the tail range `items[start..]` (used when new items are
    /// appended while shuffle is on, without churning rows already in the
    /// queue). The current item stays current by id.
    pub fn shuffle_from(&mut self, start: usize, rng: &mut Rng) -> bool {
        if start >= self.items.len() || self.items.len() - start < 2 {
            return true;
        }
        rng.shuffle(&mut self.items[start..]);
        self.bump_revision();
        if self.current_id != 0 {
            let index = self.index_of_id(self.current_id);
            self.set_current_index_internal(index);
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
#[path = "../tests/playlist/mod.rs"]
mod tests;
