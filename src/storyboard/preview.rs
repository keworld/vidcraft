//! Hover preview for playlist items: one keyframe slideshow at a time.
//!
//! A hovered item starts after a short intent delay and then steps through
//! its keyframes (no tweening). The keyframe grid is the same shared cache as
//! the seek-bar thumbnails: whoever needs it first creates it, everyone else
//! reuses it. Only one preview runs at a time and everything is dropped on
//! mouse leave.

use std::time::{Duration, Instant};

use egui::TextureHandle;

use super::service::StoryboardService;

/// Hover intent: start only after the pointer rested this long.
pub const HOVER_INTENT: Duration = Duration::from_millis(400);
/// Fixed step between keyframes (12 images per second).
pub const STEP: Duration = Duration::from_micros(83_333);
/// Hold the static preview until this many keyframes exist (no flicker).
pub const START_FRAMES: usize = 8;

/// Kept index range after dropping ~5 % at each end: the trim only happens
/// when at least `min_kept` keyframes remain (the same threshold that decides
/// when the animation may start).
pub fn trim_bounds(len: usize, min_kept: usize) -> (usize, usize) {
    if len == 0 {
        return (0, 0);
    }
    let cut = ((len as f64) * 0.05).floor() as usize;
    if cut == 0 {
        return (0, len);
    }
    let (start, end) = (cut, len - cut);
    if end - start >= min_kept {
        (start, end)
    } else {
        (0, len)
    }
}

/// Drop ~5 % of the keyframes at each end (usually logo/black) only when at
/// least [`START_FRAMES`] keyframes remain.
#[cfg(test)]
pub fn trimmed(pts: &[u64]) -> &[u64] {
    let (start, end) = trim_bounds(pts.len(), START_FRAMES);
    &pts[start..end]
}

/// Item under the pointer this frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoveredItem {
    pub index: usize,
    pub path: String,
}

/// The drawn hover image: one playlist index plus its texture.
#[derive(Clone)]
pub struct HoverImage {
    pub index: usize,
    pub texture: TextureHandle,
}

impl std::fmt::Debug for HoverImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HoverImage")
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

struct Active {
    path: String,
    /// Hovering the playing media: its storyboard instance is used directly.
    uses_main: bool,
    index: usize,
    next_step_at: Instant,
    /// Every keyframe loaded from the source so far (grows during the scan).
    pts: Vec<u64>,
    /// Kept window inside `pts` after the 5 % trim.
    trim_start: usize,
    trim_end: usize,
    next_pts_index: usize,
    texture: Option<TextureHandle>,
}

/// Hover-preview state machine. One instance per playlist panel.
#[derive(Default)]
pub struct HoverPreview {
    /// Path under the pointer and when it started resting there.
    intent: Option<(String, Instant)>,
    active: Option<Active>,
    /// Media currently loaded in the preview service (avoid reloads).
    loaded: Option<String>,
    /// Path whose preview could not be prepared: never retried this session.
    failed: Option<String>,
}

impl HoverPreview {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether any preview is running (or about to).
    #[cfg(test)]
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Feed this frame's hover and both storyboard instances; returns the
    /// image to draw for `hovered.index`, if any.
    ///
    /// `main` is the playing media's instance, `preview` the spare one used
    /// for other files (the single ffmpeg child is shared: the main scan is
    /// paused while the preview scans).
    pub fn update(
        &mut self,
        ctx: &egui::Context,
        now: Instant,
        hovered: Option<&HoveredItem>,
        enabled: bool,
        main: &mut StoryboardService,
        preview: &mut StoryboardService,
    ) -> Option<HoverImage> {
        let target = hovered.filter(|_| enabled);
        // Hover intent: restart the timer whenever the pointer changes item.
        let arrived = match target {
            Some(item) => match &self.intent {
                Some((path, since)) if path == &item.path => {
                    now.saturating_duration_since(*since) >= HOVER_INTENT
                }
                _ => {
                    self.intent = Some((item.path.clone(), now));
                    false
                }
            },
            None => {
                self.intent = None;
                false
            }
        };
        if !arrived {
            self.stop(main, preview);
            return None;
        }
        let item = target.unwrap();
        // Start (or keep) the slideshow for this item.
        let needs_start = match &self.active {
            Some(active) => active.path != item.path,
            None => true,
        };
        if needs_start {
            if self.failed.as_deref() == Some(item.path.as_str()) {
                return None;
            }
            self.stop(main, preview);
            if !std::path::Path::new(&item.path).is_file() {
                // URLs and vanished files have no keyframe grid.
                self.failed = Some(item.path.clone());
                return None;
            }
            let uses_main = main.is_current_media(&item.path);
            if !uses_main {
                // The preview scan takes the single ffmpeg child.
                main.pause_scan();
                let key = crate::file_id::key_for(std::path::Path::new(&item.path));
                if !preview.set_media_preview(&item.path, &key) {
                    main.resume_scan();
                    self.failed = Some(item.path.clone());
                    return None;
                }
                self.loaded = Some(item.path.clone());
            }
            self.active = Some(Active {
                path: item.path.clone(),
                uses_main,
                index: item.index,
                next_step_at: now,
                pts: Vec::new(),
                trim_start: 0,
                trim_end: 0,
                next_pts_index: 0,
                texture: None,
            });
        }
        let active = self.active.as_mut()?;
        // Single-child invariant: if the main instance started scanning again
        // (a new media was opened) while this preview runs, pause it again.
        if !active.uses_main {
            main.pause_scan();
        }
        let service: &mut StoryboardService = if active.uses_main { main } else { preview };
        if now >= active.next_step_at {
            // Pull only the keyframes appended since the last step: the scan
            // grows the list, so no per-step copy of the whole grid.
            let count = service.keyframe_count();
            while active.pts.len() < count {
                match service.keyframe_pts(active.pts.len()) {
                    Some(pts) => active.pts.push(pts),
                    None => break,
                }
            }
            if active.pts.len() >= START_FRAMES || service.keyframes_complete() {
                (active.trim_start, active.trim_end) =
                    trim_bounds(active.pts.len(), START_FRAMES);
            }
            if active.trim_end <= active.trim_start {
                // Not enough keyframes yet: keep the static preview, retry soon.
                active.next_step_at = now + Duration::from_millis(100);
            } else {
                if active.next_pts_index < active.trim_start
                    || active.next_pts_index >= active.trim_end
                {
                    active.next_pts_index = active.trim_start;
                } else {
                    active.next_pts_index += 1;
                    if active.next_pts_index >= active.trim_end {
                        active.next_pts_index = active.trim_start;
                    }
                }
                let pts = active.pts[active.next_pts_index];
                if let Some(hit) = service.lookup(ctx, pts as f64 / 1000.0) {
                    active.texture = Some(hit.texture);
                }
                active.next_step_at = now + STEP;
            }
        }
        ctx.request_repaint_after(active.next_step_at.saturating_duration_since(now));
        active.texture.clone().map(|texture| HoverImage {
            index: active.index,
            texture,
        })
    }

    /// Drop the running preview and release its RAM immediately.
    fn stop(&mut self, main: &mut StoryboardService, preview: &mut StoryboardService) {
        if self.active.take().is_some() {
            if self.loaded.take().is_some() {
                preview.reset();
            }
            main.resume_scan();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore] // real media + ffprobe/ffmpeg
    fn hover_preview_plays_keyframes_from_real_media() {
        let path = "/tmp/opencode/vc/2997_30s.mp4";
        if !std::path::Path::new(path).exists() {
            eprintln!("skipping: missing probe media {path}");
            return;
        }
        let ctx = egui::Context::default();
        let mut main = StoryboardService::new();
        let mut preview = StoryboardService::new();
        let mut hover = HoverPreview::new();
        let item = HoveredItem {
            index: 3,
            path: path.to_string(),
        };
        let start = Instant::now();
        let mut image = None;
        for i in 0..200 {
            preview.poll();
            let now = start + Duration::from_millis(i * 50);
            if let Some(hit) = hover.update(&ctx, now, Some(&item), true, &mut main, &mut preview) {
                image = Some(hit);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let image = image.expect("animation starts once enough keyframes exist");
        assert_eq!(image.index, 3);
        assert!(hover.is_active());
        // Leaving the item stops it and frees the preview RAM immediately.
        let _ = hover.update(&ctx, start + Duration::from_secs(30), None, true, &mut main, &mut preview);
        assert!(!hover.is_active());
        assert_eq!(preview.keyframe_count(), 0);
    }

    #[test]
    fn trim_drops_five_percent_at_both_ends_but_never_everything() {
        let pts: Vec<u64> = (0..100).collect();
        let kept = trimmed(&pts);
        assert_eq!(kept.len(), 90);
        assert_eq!(kept.first(), Some(&5));
        assert_eq!(kept.last(), Some(&94));
        // Very short lists lose nothing.
        assert_eq!(trimmed(&[1, 2, 3]), &[1, 2, 3]);
        assert_eq!(trimmed(&[1]), &[1]);
        assert_eq!(trimmed(&[]), &[]);
        // Bounds: kept window, or the whole list when too little would remain.
        assert_eq!(trim_bounds(100, START_FRAMES), (5, 95));
        assert_eq!(trim_bounds(100, 95), (0, 100));
        assert_eq!(trim_bounds(3, START_FRAMES), (0, 3));
        assert_eq!(trim_bounds(0, START_FRAMES), (0, 0));
    }
}
