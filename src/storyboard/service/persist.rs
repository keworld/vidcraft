//! Cache persistence of the storyboard service: restore on open and
//! checkpoint of new keyframes plus the resume watermark.

use super::super::cache::{StoredMeta, StoryboardCache};
use super::super::map::Layout;
use super::super::types::{Frame, Generation};
use super::buffer::StoryboardBuffer;
use super::core::StoryboardService;

/// What a cached entry restored into the buffer.
pub(super) struct Restored {
    /// The whole grid is in RAM: no scan child is needed.
    pub(super) complete: bool,
    /// Everything before this PTS has been scanned (resume watermark).
    pub(super) scanned_to_ms: u64,
}

/// Load `media_key`'s cached keyframes into `buffer`. `None` when there is no
/// cache entry (the caller then starts a scan from zero).
pub(super) fn restore(
    cache: &mut Option<std::rc::Rc<std::cell::RefCell<StoryboardCache>>>,
    buffer: &mut StoryboardBuffer,
    media_key: &str,
    layout: Layout,
    generation: Generation,
) -> Option<Restored> {
    let cached = cache.as_mut()?.borrow_mut().load(media_key, layout)?;
    let (thumb_w, thumb_h) = cached.thumb;
    for (pts_ms, frame) in cached.keyframes {
        buffer.store_keyframe(generation, pts_ms, thumb_w, thumb_h, frame);
    }
    Some(Restored {
        complete: cached.meta.keyframes_complete,
        scanned_to_ms: cached
            .meta
            .keyframes_scanned_to_ms
            .max(buffer.last_pts().unwrap_or(0)),
    })
}

/// Persist the keyframes stored since the last checkpoint plus the
/// metadata/watermark.
pub(super) fn checkpoint(
    cache: &mut Option<std::rc::Rc<std::cell::RefCell<StoryboardCache>>>,
    buffer: &StoryboardBuffer,
    pending_keyframes: &mut Vec<u64>,
    keyframes_complete: bool,
    scanned_to_ms: u64,
    dirty: &mut bool,
) {
    if pending_keyframes.is_empty() && !*dirty {
        return;
    }
    let Some(cache) = cache.as_mut() else {
        pending_keyframes.clear();
        return;
    };
    let mut cache = cache.borrow_mut();
    let (Some(layout), Some(key), Some(thumb)) = (
        buffer.layout(),
        buffer.media_key(),
        buffer.frame_size(),
    ) else {
        return;
    };
    let meta = StoredMeta {
        keyframes: buffer.keyframes().iter().map(|(pts, _)| *pts).collect(),
        keyframes_complete,
        keyframes_scanned_to_ms: scanned_to_ms,
    };
    let pending: Vec<(u64, &Frame)> = pending_keyframes
        .iter()
        .filter_map(|pts| buffer.frame_at(*pts).map(|frame| (*pts, frame)))
        .collect();
    match cache.checkpoint(key, layout, thumb, &pending, &meta) {
        Ok(()) => {
            pending_keyframes.clear();
            *dirty = false;
        }
        Err(error) => {
            eprintln!("vidcraft: storyboard cache checkpoint failed: {error}");
            pending_keyframes.clear();
        }
    }
}

/// Directories the legacy thumbnail pipeline could have created (exact
/// allowlist: nothing else is ever deleted).
pub fn legacy_cache_paths(
    xdg_cache: Option<&std::path::Path>,
    home: Option<&std::path::Path>,
    temp: &std::path::Path,
) -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    if let Some(dir) = xdg_cache {
        paths.push(dir.join("VidCraft").join("thumbnails"));
    }
    if let Some(dir) = home {
        paths.push(dir.join(".cache").join("VidCraft").join("thumbnails"));
    }
    paths.push(temp.join("VidCraft-thumbnails"));
    paths.dedup();
    paths
}

/// Delete the given legacy cache directories; returns those actually removed.
pub fn cleanup_paths(paths: &[std::path::PathBuf]) -> Vec<std::path::PathBuf> {
    let mut removed = Vec::new();
    for path in paths {
        if path.is_dir() && std::fs::remove_dir_all(path).is_ok() {
            removed.push(path.clone());
        }
    }
    removed
}

/// One-time removal of the legacy on-disk thumbnail cache at startup.
pub fn cleanup_legacy_cache() {
    let xdg = std::env::var_os("XDG_CACHE_HOME").map(std::path::PathBuf::from);
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let temp = std::env::temp_dir();
    let paths = legacy_cache_paths(xdg.as_deref(), home.as_deref(), &temp);
    let _ = cleanup_paths(&paths);
}

impl StoryboardService {
    /// Persist the keyframes stored since the last checkpoint plus the
    /// metadata/watermark.
    pub(super) fn checkpoint(&mut self) {
        checkpoint(
            &mut self.cache,
            &self.buffer,
            &mut self.pending_keyframes,
            self.keyframes_complete,
            self.scanned_to_ms,
            &mut self.dirty,
        );
    }
}
