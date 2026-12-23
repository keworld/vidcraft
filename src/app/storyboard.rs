//! Storyboard controller: RAM storyboard of the current media, the spare
//! instance for playlist hover previews, and the thumbnail overlays shared by
//! the seek tooltip and the scrub overlay.

use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::Instant;

use crate::player::Player;
use crate::playlist::Playlist;
use crate::settings::Settings;
use crate::storyboard::preview::{HoverImage, HoverPreview, HoveredItem, PREPARE_POLL};
use crate::storyboard::service::{StoryboardService, ThumbnailHit};
use crate::settings::keys;

/// A source-fps probe running off the UI thread for the media starting.
///
/// ffprobe is an external process: run synchronously it took ~70 ms on the
/// UI thread, right in the pass that shows the first picture (the hover
/// preview runs its probe in a thread for the same reason).
struct PendingProbe {
    path: String,
    rx: Receiver<Option<f64>>,
}

impl PendingProbe {
    fn start(path: &str) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let owned = path.to_string();
        std::thread::spawn(move || {
            let _ = tx.send(crate::storyboard::generator::probe_source_fps(&owned));
        });
        Self {
            path: path.to_string(),
            rx,
        }
    }

    /// The probe's answer once its thread reported; `None` while it runs.
    fn poll(&self) -> Option<Option<f64>> {
        use std::sync::mpsc::TryRecvError;
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            // The thread died without an answer: treat as "unknown fps".
            Err(TryRecvError::Disconnected) => Some(None),
        }
    }
}

/// Owns every storyboard instance and the preview/overlay images derived from
/// them.
pub(crate) struct StoryboardController {
    /// RAM storyboard of the current media (hover is a lookup only).
    pub(crate) service: StoryboardService,
    /// Storyboard generation waits for the duration once the file is loaded.
    pub(crate) pending: bool,
    /// Spare storyboard instance for playlist hover previews (one media at a
    /// time, released on mouse leave).
    pub(crate) preview_service: StoryboardService,
    /// Hover preview state machine (one slideshow at a time).
    pub(crate) hover_preview: HoverPreview,
    /// Image produced by the hover preview, drawn on the next frame.
    pub(crate) hover_image: Option<HoverImage>,
    /// Last decoded thumbnail (tooltip and full-video overlay share it).
    pub(crate) hover_thumbnail: Option<ThumbnailHit>,
    /// Thumbnail painted over the whole video surface while scrubbing.
    pub(crate) overlay_thumbnail: Option<ThumbnailHit>,
    /// Source-fps probe of the media starting (runs in a thread).
    probe: Option<PendingProbe>,
}

impl StoryboardController {
    pub(crate) fn new(settings: &Settings) -> Self {
        // Persistent storyboard cache (2 GiB SQLite, LRU): reopening a video
        // restores its thumbnails instead of decoding them again. Failures
        // only disable the cache, never playback.
        // One SQLite connection shared by both services (UI thread only).
        let cache = crate::storyboard::cache::StoryboardCache::open_default()
            .map(|cache| std::rc::Rc::new(std::cell::RefCell::new(cache)));
        let mut service = StoryboardService::new();
        service.set_cache(cache.clone());
        let threads = settings.int_setting(keys::STORYBOARD_THREADS).max(1) as usize;
        service.set_threads(threads);
        // The playing media's cache entry is pinned: eviction can never
        // remove it while it is in use.
        service.set_pins_active_media(true);
        let mut preview_service = StoryboardService::new();
        preview_service.set_cache(cache);
        preview_service.set_threads(threads);
        Self {
            service,
            pending: false,
            preview_service,
            hover_preview: HoverPreview::new(),
            hover_image: None,
            hover_thumbnail: None,
            overlay_thumbnail: None,
            probe: None,
        }
    }

    pub(crate) fn poll(&mut self) {
        self.service.poll();
        self.preview_service.poll();
    }

    /// Re-open the current media so a new storyboard setting takes effect
    /// now. The partial storyboard is checkpointed and resumed, so this does
    /// not throw away decoded slots.
    pub(crate) fn restart(&mut self, settings: &Settings, player: &Player, playlist: &Playlist) {
        if !settings.bool_setting(keys::STORYBOARD_ENABLED) {
            self.service.reset();
            return;
        }
        let Some(path) = playlist.current_item().map(|item| item.path.clone()) else {
            return;
        };
        let duration = player.duration();
        if duration <= 0.0 {
            return;
        }
        let key = crate::file_id::key_for(Path::new(&path));
        let source_fps = crate::storyboard::generator::probe_source_fps(&path);
        self.service
            .set_media(&path, &key, (duration * 1000.0).round() as u64, source_fps);
    }

    pub(crate) fn apply_enabled(
        &mut self,
        enabled: bool,
        settings: &mut Settings,
        player: &Player,
        playlist: &Playlist,
    ) {
        settings.set(keys::STORYBOARD_ENABLED, enabled);
        let _ = settings.save();
        if enabled {
            self.pending = true;
            self.restart(settings, player, playlist);
        } else {
            self.service.disable();
            self.pending = false;
            self.hover_thumbnail = None;
            self.overlay_thumbnail = None;
        }
    }

    /// Once per media, when the duration is known: start storyboard generation.
    pub(crate) fn pump(
        &mut self,
        ctx: &egui::Context,
        pending_autoplay: bool,
        player: &Player,
        playlist: &Playlist,
    ) {
        if !self.pending {
            return;
        }
        // Start the storyboard once the new video actually plays: an ffprobe
        // spawn and a cache load must not compete with the switch.
        if pending_autoplay {
            return;
        }
        let duration = player.duration();
        if duration <= 0.0 {
            return;
        }
        let Some(path) = playlist.current_item().map(|item| item.path.clone()) else {
            return;
        };
        let key = crate::file_id::key_for(Path::new(&path));
        // One ffprobe at media load: the layout is never denser than the
        // source frame rate (denser slots would repeat the same frame).
        // It runs in a thread: synchronously it took ~70 ms on the UI
        // thread, in the pass that shows the first picture.
        if self.probe.as_ref().map(|probe| probe.path.as_str()) != Some(path.as_str()) {
            self.probe = Some(PendingProbe::start(&path));
        }
        let Some(source_fps) = self.probe.as_ref().and_then(PendingProbe::poll) else {
            // Still probing: nothing else would repaint before it answers.
            ctx.request_repaint_after(PREPARE_POLL);
            return;
        };
        self.probe = None;
        self.service
            .set_media(&path, &key, (duration * 1000.0).round() as u64, source_fps);
        self.pending = false;
    }

    /// Feed the playlist hover and both storyboard instances for this frame.
    pub(crate) fn update_hover(
        &mut self,
        ctx: &egui::Context,
        now: Instant,
        hovered: Option<&HoveredItem>,
        enabled: bool,
    ) {
        self.hover_image = self.hover_preview.update(
            ctx,
            now,
            hovered,
            enabled,
            &mut self.service,
            &mut self.preview_service,
        );
    }

    /// Texture painted over the video while scrubbing (or until the seek
    /// handoff ends), preferring the committed overlay image.
    pub(crate) fn overlay_texture(
        &self,
        scrubbing: bool,
        handoff: bool,
    ) -> Option<egui::TextureHandle> {
        if scrubbing || handoff {
            self.overlay_thumbnail
                .as_ref()
                .map(|hit| hit.texture.clone())
                .or_else(|| self.hover_thumbnail.as_ref().map(|hit| hit.texture.clone()))
        } else {
            None
        }
    }

    /// A new video is loaded: the storyboard of the previous media goes away
    /// unless the file is a replay of the same media.
    pub(crate) fn on_video_loaded(&mut self, settings: &Settings, playlist: &Playlist) {
        self.hover_thumbnail = None;
        self.overlay_thumbnail = None;
        // Replaying the same file (EOF -> play, seek to start, repeat one)
        // reloads it through mpv but must NOT decode every thumbnail again:
        // the RAM storyboard for that file is still valid.
        if !storyboard_reusable(
            self.service.media_key(),
            playlist.current_item().map(|item| item.path.as_str()),
        ) {
            self.service.reset();
            self.pending = settings.bool_setting(keys::STORYBOARD_ENABLED);
        }
    }

    /// Apply a thread-count change: reload the active storyboard with the new
    /// count (the cached keyframe grid is resumed, not rescanned).
    pub(crate) fn set_threads(
        &mut self,
        threads: usize,
        settings: &Settings,
        player: &Player,
        playlist: &Playlist,
    ) {
        self.service.set_threads(threads);
        if settings.bool_setting(keys::STORYBOARD_ENABLED) {
            self.restart(settings, player, playlist);
        }
    }
}

/// Whether a (re)loaded file is the media the storyboard already belongs to.
/// Replaying the same file keeps the decoded thumbnails; a different file
/// (or none) forces a fresh storyboard.
pub(super) fn storyboard_reusable(storyboard_key: Option<&str>, media_path: Option<&str>) -> bool {
    match (storyboard_key, media_path) {
        (Some(key), Some(path)) => key == crate::file_id::key_for(Path::new(path)),
        _ => false,
    }
}

#[cfg(test)]
#[path = "../tests/app/storyboard.rs"]
mod tests;
