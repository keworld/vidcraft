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

/// Drop ~5 % of the keyframes at each end (usually logo/black) only when at
/// least [`START_FRAMES`] keyframes remain: the same threshold that decides
/// when the animation may start, so trimming never takes it below it.
pub fn trimmed(pts: &[u64]) -> &[u64] {
    trimmed_keeping(pts, START_FRAMES)
}

fn trimmed_keeping(pts: &[u64], min_kept: usize) -> &[u64] {
    if pts.is_empty() {
        return pts;
    }
    let cut = ((pts.len() as f64) * 0.05).floor() as usize;
    if cut == 0 {
        return pts;
    }
    let start = cut;
    let end = pts.len().saturating_sub(cut);
    if end.saturating_sub(start) >= min_kept {
        &pts[start..end]
    } else {
        pts
    }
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
    pts: Vec<u64>,
    next_pts_index: usize,
    texture: Option<TextureHandle>,
    shown_pts: Option<u64>,
    /// The source scan finished: the keyframe list no longer changes.
    source_complete: bool,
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
                next_pts_index: 0,
                texture: None,
                shown_pts: None,
                source_complete: false,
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
            // Refresh the source list only per step: while the scan appends it
            // changes, afterwards it is stable (no per-frame copy).
            if !active.source_complete {
                let all = service.keyframe_times();
                active.source_complete = service.keyframes_complete();
                if all.len() >= START_FRAMES || active.source_complete {
                    let kept = trimmed(&all);
                    if kept != active.pts.as_slice() {
                        active.pts = kept.to_vec();
                    }
                }
            }
            if active.pts.is_empty() {
                // Not enough keyframes yet: keep the static preview, retry soon.
                active.next_step_at = now + Duration::from_millis(100);
            } else {
                active.next_pts_index = (active.next_pts_index + 1) % active.pts.len();
                let pts = active.pts[active.next_pts_index];
                if let Some(hit) = service.lookup(ctx, pts as f64 / 1000.0) {
                    active.texture = Some(hit.texture);
                    active.shown_pts = Some(pts);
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
        assert!(preview.keyframe_times().is_empty());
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
        // The trim is skipped when it would leave fewer than START_FRAMES.
        assert_eq!(trimmed_keeping(&pts, START_FRAMES), &pts[5..95]);
        assert_eq!(trimmed_keeping(&pts, 95), &pts[..]);
    }
}
