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
    /// A hover preview waiting for its media probe (ffprobe runs in a
    /// thread: two synchronous spawns were ~140 ms on the UI thread).
    preparing: Option<Preparing>,
    /// Probe results by path (bounded): the next hover costs nothing.
    probes: std::collections::HashMap<String, Option<(u64, Option<f64>)>>,
}

/// A running media probe: duration and source fps of the hovered file.
struct Preparing {
    path: String,
    rx: std::sync::mpsc::Receiver<Option<(u64, Option<f64>)>>,
}

/// Answer of [`HoverPreview::probe`].
enum ProbeResult {
    Ready(Option<(u64, Option<f64>)>),
    Pending,
}

/// Repaint period while a probe runs.
pub const PREPARE_POLL: Duration = Duration::from_millis(16);
/// Probe results kept per session before the table is dropped.
pub const PROBE_CACHE_LIMIT: usize = 256;

impl HoverPreview {
    pub fn new() -> Self {
        Self::default()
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
        let item = target?;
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
                // Probe first (in a thread), then take the single ffmpeg
                // child: the main scan is paused only for the real start.
                let key = crate::file_id::key_for(std::path::Path::new(&item.path));
                match self.probe(&item.path) {
                    ProbeResult::Pending => {
                        ctx.request_repaint_after(PREPARE_POLL);
                        return None;
                    }
                    ProbeResult::Ready(None) => {
                        self.failed = Some(item.path.clone());
                        return None;
                    }
                    ProbeResult::Ready(Some((duration, fps))) => {
                        main.pause_scan();
                        if !preview.set_media_preview(&item.path, &key, duration, fps) {
                            main.resume_scan();
                            self.failed = Some(item.path.clone());
                            return None;
                        }
                        self.loaded = Some(item.path.clone());
                    }
                }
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
                (active.trim_start, active.trim_end) = trim_bounds(active.pts.len(), START_FRAMES);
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

    /// Duration and source fps of `path`: from the cache, from a running
    /// probe, or by starting one. ffprobe never runs on the UI thread.
    fn probe(&mut self, path: &str) -> ProbeResult {
        use std::sync::mpsc::TryRecvError;

        if let Some(cached) = self.probes.get(path) {
            return ProbeResult::Ready(*cached);
        }
        if let Some(preparing) = self.preparing.take_if(|preparing| preparing.path == path) {
            match preparing.rx.try_recv() {
                Ok(result) => {
                    self.remember_probe(path, result);
                    return ProbeResult::Ready(result);
                }
                Err(TryRecvError::Empty) => {
                    self.preparing = Some(preparing);
                    return ProbeResult::Pending;
                }
                Err(TryRecvError::Disconnected) => return ProbeResult::Ready(None),
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let owned = path.to_string();
        std::thread::spawn(move || {
            let result = super::generator::probe_duration_ms(&owned)
                .map(|duration| (duration, super::generator::probe_source_fps(&owned)));
            let _ = tx.send(result);
        });
        self.preparing = Some(Preparing {
            path: path.to_string(),
            rx,
        });
        ProbeResult::Pending
    }

    fn remember_probe(&mut self, path: &str, result: Option<(u64, Option<f64>)>) {
        if self.probes.len() >= PROBE_CACHE_LIMIT {
            self.probes.clear();
        }
        self.probes.insert(path.to_string(), result);
    }
}

#[cfg(test)]
#[path = "../tests/storyboard/preview.rs"]
mod tests;
