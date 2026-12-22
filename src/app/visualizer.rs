//! Visualizer controller: resolves the player's media facts into the
//! visualizer's frame input and hands the video surface to it when active.

use std::time::{Duration, Instant};

use crate::player::media::MediaInfo;
use crate::player::types::PlaybackState;
use crate::player::Player;
use crate::playlist::{Playlist, PlaylistItem};
use crate::settings::Settings;
use crate::visualizer::{FrameInput, MediaInput, Visualizer};

/// The track list changes on file load and when tracks are added or switched:
/// re-read it at this period instead of on every frame.
pub const MEDIA_INFO_REFRESH: Duration = Duration::from_millis(250);

/// Whether the cached track list must be re-read.
fn needs_refresh(
    generation: u64,
    cached_generation: u64,
    last: Option<Instant>,
    now: Instant,
) -> bool {
    generation != cached_generation
        || last.is_none_or(|at| now.saturating_duration_since(at) >= MEDIA_INFO_REFRESH)
}

/// The visualizer's media input from the player's track facts and the
/// playlist's current item; `None` when nothing is loaded.
fn media_input(info: &MediaInfo, item: Option<&PlaylistItem>) -> Option<MediaInput> {
    let item = item?;
    Some(MediaInput {
        path: item.path.clone(),
        stream: info
            .audio_ff_index
            .and_then(|index| u32::try_from(index).ok()),
        external: info
            .external_audio
            .clone()
            .or_else(|| (!item.audio_url.is_empty()).then(|| item.audio_url.clone())),
        has_video: info.has_video,
    })
}

/// App-side owner of the audio visualizer.
pub(crate) struct VisualizerController {
    visualizer: Visualizer,
    /// Last track-list read (throttled: several mpv property reads each).
    info: MediaInfo,
    info_generation: u64,
    info_at: Option<Instant>,
}

impl VisualizerController {
    pub(crate) fn new(settings: &Settings) -> Self {
        Self {
            visualizer: Visualizer::new(settings),
            info: MediaInfo::default(),
            info_generation: u64::MAX,
            info_at: None,
        }
    }

    /// One update per frame: media facts from mpv, the audio clock and the
    /// playback state. Schedules the visualizer's own repaints.
    pub(crate) fn update(
        &mut self,
        ctx: &egui::Context,
        player: &Player,
        playlist: &Playlist,
        settings: &Settings,
        now: Instant,
    ) {
        let generation = player.file_generation();
        if needs_refresh(generation, self.info_generation, self.info_at, now) {
            self.info = player.media_info();
            self.info_generation = generation;
            self.info_at = Some(now);
        }
        let media = media_input(&self.info, playlist.current_item());
        let input = FrameInput {
            now,
            media,
            audio_pts: player.audio_pts(),
            position: player.position(),
            speed: player.speed(),
            paused: matches!(player.state(), PlaybackState::Paused),
            idle: player.idle_active(),
            seeking: player.is_seeking(),
            generation,
        };
        if let Some(after) = self.visualizer.update(input, settings) {
            ctx.request_repaint_after(after);
        }
    }

    /// Draw over the video surface (a no-op when a real video owns it).
    pub(crate) fn paint(&mut self, ui: &egui::Ui, area: egui::Rect, title: &str) {
        self.visualizer.paint(ui, area, title);
    }

    /// Stop the decode session (app exit).
    pub(crate) fn shutdown(&mut self) {
        self.visualizer.shutdown();
    }
}

#[cfg(test)]
#[path = "../tests/app/visualizer.rs"]
mod tests;
