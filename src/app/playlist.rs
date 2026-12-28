//! Playlist controller: the queue, playback order, recent files, the dock
//! panel state/width and the background scan/load/save jobs.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::actions::CheckableState;
use crate::jobs::{JobRequest, JobResult, Jobs};
use crate::library::folder_scan::ScanError;
use crate::library::recent_files::{self, RecentFiles};
use crate::playlist::order::{PlaybackOrder, RepeatMode};
use crate::playlist::{Playlist, PlaylistItem};
use crate::settings::Settings;
use crate::storyboard::preview::HoverImage;
use crate::theme::Tokens;
use crate::ui::control_panel::{self, PlacementMode};
use crate::ui::layout::{self, PlaylistState};
use crate::ui::playlist_panel::{self, PlaylistPanelState, PlaylistRequest};
use crate::ui_state;
use crate::ui_state::UiState;

use super::{notify_error, notify_info};
use crate::settings::keys;

/// Per-frame inputs of the playlist dock.
pub(crate) struct DockContext<'a> {
    pub(crate) now: Instant,
    pub(crate) plan: &'a layout::LayoutPlan,
    pub(crate) settings: &'a mut Settings,
    pub(crate) checkables: &'a mut CheckableState,
    pub(crate) hover_image: Option<HoverImage>,
    pub(crate) overlay_opacity: f32,
    pub(crate) filmstrip: bool,
}

/// One deferred action requested by the playlist dock this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DockAction {
    Play(usize),
    AddFiles,
    SavePlaylist,
    LoadPlaylist,
}

/// Owns the playlist, its playback order and the dock panel state.
pub(crate) struct PlaylistController {
    pub(crate) playlist: Playlist,
    pub(crate) order: PlaybackOrder,
    pub(crate) recent: RecentFiles,
    pub(crate) panel: PlaylistPanelState,
    /// Playlist dock width, persisted after the user stops dragging it.
    pub(crate) width: f32,
    pub(crate) width_changed_at: Option<Instant>,
    pub(crate) jobs: Jobs,
    pub(crate) startup_paths: Vec<String>,
    /// Paths forwarded by later launches in one-instance mode (empty = focus).
    pub(crate) forwarded_paths: Option<std::sync::mpsc::Receiver<Vec<PathBuf>>>,
}

impl PlaylistController {
    pub(crate) fn new(settings: &Settings, ui_state: &UiState) -> Self {
        let mut order = PlaybackOrder::new(shuffle_seed());
        let repeat = RepeatMode::from_i32(ui_state.int(ui_state::REPEAT_MODE) as i32)
            .unwrap_or(RepeatMode::Off);
        order.set_repeat_mode(repeat);
        order.set_shuffle(ui_state.bool(ui_state::SHUFFLE));
        order.set_stop_after_current(ui_state.bool(ui_state::STOP_AFTER_CURRENT));
        let recent =
            RecentFiles::from_setting(settings.get(recent_files::SETTINGS_KEY).unwrap_or(""));
        // Preview width is persisted (Ctrl+wheel zoom in the playlist).
        let mut panel = PlaylistPanelState::with_preview_width(
            settings
                .get_f64("playlist/previewWidth")
                .map(|width| width as f32),
        );
        // Restore the sort selection (default: name, ascending).
        panel.sort_mode = crate::playlist::SortMode::from_setting(
            settings
                .get(keys::PLAYLIST_SORT_MODE)
                .unwrap_or("name"),
        );
        panel.sort_ascending = settings.bool_setting(keys::PLAYLIST_SORT_ASCENDING);
        Self {
            playlist: Playlist::new(),
            order,
            recent,
            panel,
            // Dock width: restored at startup, saved after the drag.
            width: settings.f64_setting(keys::PLAYLIST_WIDTH) as f32,
            width_changed_at: None,
            jobs: Jobs::new(),
            startup_paths: Vec::new(),
            forwarded_paths: None,
        }
    }

    // ----- opening files ---------------------------------------------------

    /// Append paths (folders are scanned) and return the playlist indexes
    /// they resolve to, in order. A file already in the playlist resolves to
    /// its existing item instead of being added twice.
    fn append_paths(&mut self, paths: Vec<PathBuf>, settings: &Settings) -> Vec<usize> {
        let mut targets = Vec::new();
        for path in paths {
            if path.is_dir() {
                self.start_scan(path.to_string_lossy().into_owned(), false, settings);
            } else {
                let text = path.to_string_lossy().into_owned();
                if let Some(existing) = self.playlist.index_of_path(&text) {
                    targets.push(existing);
                } else if self.playlist.append_item(&text, "", None).is_some() {
                    targets.push(self.playlist.len() - 1);
                }
            }
        }
        targets
    }

    /// Append paths and return the entry to start when `play_first`.
    pub(crate) fn open_paths(
        &mut self,
        paths: Vec<PathBuf>,
        play_first: bool,
        settings: &Settings,
    ) -> Option<usize> {
        let added = self.append_paths(paths, settings);
        if play_first {
            added.first().copied()
        } else {
            None
        }
    }

    /// Append paths and return the newest (last added) item.
    pub(crate) fn open_paths_play_newest(
        &mut self,
        paths: Vec<PathBuf>,
        settings: &Settings,
    ) -> Option<usize> {
        let added = self.append_paths(paths, settings);
        added.last().copied()
    }

    pub(crate) fn start_scan(&mut self, folder: String, replace: bool, settings: &Settings) {
        let recursive = settings.bool_setting("scanRecursive");
        self.jobs.spawn(JobRequest::ScanFolder {
            folder,
            recursive,
            replace,
        });
    }

    /// Drain the startup paths (they are opened once).
    pub(crate) fn take_startup_paths(&mut self) -> Vec<PathBuf> {
        self.startup_paths.drain(..).map(PathBuf::from).collect()
    }

    /// Paths forwarded by a later launch in one-instance mode: add them to the
    /// playlist and return the entries to play in this window.
    pub(crate) fn poll_forwarded(
        &mut self,
        ctx: &egui::Context,
        settings: &Settings,
    ) -> Vec<usize> {
        let Some(receiver) = self.forwarded_paths.as_ref() else {
            return Vec::new();
        };
        let mut messages = Vec::new();
        while let Ok(message) = receiver.try_recv() {
            messages.push(message);
        }
        let mut play = Vec::new();
        for paths in messages {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            if !paths.is_empty() {
                play.extend(self.open_paths_play_newest(paths, settings));
            }
        }
        play
    }

    /// Drain background job results; returns the entries to start when an
    /// Open Folder scan replaced and ordered the playlist.
    pub(crate) fn pump_jobs(&mut self) -> Vec<usize> {
        let mut play = Vec::new();
        for result in self.jobs.poll() {
            match result {
                JobResult::Scanned {
                    folder,
                    replace,
                    result,
                } => match result {
                    Ok(items) => {
                        let items: Vec<PlaylistItem> = items
                            .into_iter()
                            .map(|item| PlaylistItem {
                                path: item.path,
                                title: item.title,
                                ..PlaylistItem::default()
                            })
                            .collect();
                        if replace {
                            if let Some(index) = self.replace_playlist_for_playback(items) {
                                play.push(index);
                            }
                        } else if !items.is_empty() {
                            let row = self.playlist.len();
                            self.playlist.insert_items(row, items);
                        }
                        notify_info(format!("Scanned {folder}"));
                    }
                    Err(ScanError::Cancelled) => {}
                    Err(ScanError::Io(message)) => notify_error(message),
                },
                JobResult::PlaylistLoaded { path, result } => match result {
                    Ok(items) => {
                        let current = self
                            .playlist
                            .current_item()
                            .map(|item| item.path.clone())
                            .unwrap_or_default();
                        self.playlist.replace_items(items, &current);
                        notify_info(format!("Loaded playlist {path}"));
                    }
                    Err(message) => notify_error(message),
                },
                JobResult::PlaylistSaved { path, result } => match result {
                    Ok(()) => notify_info(format!("Saved playlist {path}")),
                    Err(message) => notify_error(message),
                },
            }
        }
        play
    }

    /// Open Folder scan completed: replace the playlist, order its items by
    /// the saved sort (or shuffle the items themselves when shuffle is on)
    /// BEFORE playback starts, and return the first entry to play.
    fn replace_playlist_for_playback(&mut self, items: Vec<PlaylistItem>) -> Option<usize> {
        self.playlist.replace_items(items, "");
        if self.playlist.is_empty() {
            return None;
        }
        if self.order.shuffle() {
            self.playlist.shuffle_items(self.order.rng());
            self.order.set_items_shuffled(true);
        } else {
            let _ = self
                .playlist
                .sort_items(self.panel.sort_mode, self.panel.sort_ascending);
        }
        self.playlist.set_current_index(Some(0));
        Some(0)
    }

    // ----- persistence -----------------------------------------------------

    pub(crate) fn persist_order_settings(&mut self, settings: &mut Settings) {
        let repeat = self.order.repeat_mode().as_i32();
        if settings.get_int(keys::PLAYLIST_REPEAT_MODE) != Some(i64::from(repeat)) {
            settings.set(keys::PLAYLIST_REPEAT_MODE, repeat);
            let _ = settings.save();
        }
        let shuffle = self.order.shuffle();
        if settings.get_bool(keys::PLAYLIST_SHUFFLE) != Some(shuffle) {
            settings.set(keys::PLAYLIST_SHUFFLE, shuffle);
            let _ = settings.save();
        }
        let sort_mode = self.panel.sort_mode.as_setting();
        if settings.get(keys::PLAYLIST_SORT_MODE) != Some(sort_mode) {
            settings.set(keys::PLAYLIST_SORT_MODE, sort_mode);
            let _ = settings.save();
        }
        let sort_ascending = self.panel.sort_ascending;
        if settings.get_bool(keys::PLAYLIST_SORT_ASCENDING) != Some(sort_ascending) {
            settings.set(keys::PLAYLIST_SORT_ASCENDING, sort_ascending);
            let _ = settings.save();
        }
    }

    pub(crate) fn persist_recent(&mut self, settings: &mut Settings) {
        settings.set(recent_files::SETTINGS_KEY, self.recent.to_setting());
        let _ = settings.save();
    }

    /// Persist the dock/preview widths once their drags settle. Returns true
    /// when a value was written.
    pub(crate) fn persist_widths(&mut self, now: Instant, settings: &mut Settings) -> bool {
        let mut dirty = false;
        // A Ctrl+wheel zoom of the playlist previews settles into the config.
        if let Some(width) = self.panel.settled_preview_width(now) {
            settings.set("playlist/previewWidth", width);
            dirty = true;
        }
        // Same for the playlist dock width once the drag stops.
        if let Some(width) = settled_width(now, self.width_changed_at, self.width) {
            self.width_changed_at = None;
            settings.set(keys::PLAYLIST_WIDTH, width);
            dirty = true;
        }
        dirty
    }

    // ----- dock UI ----------------------------------------------------------

    /// Draw the playlist dock for one frame and return its deferred actions.
    pub(crate) fn show_dock(
        &mut self,
        ui: &mut egui::Ui,
        context: DockContext<'_>,
    ) -> Vec<DockAction> {
        let DockContext {
            now,
            plan,
            settings,
            checkables,
            hover_image,
            overlay_opacity,
            filmstrip,
        } = context;
        let mut actions = Vec::new();
        if plan.playlist != PlaylistState::Expanded {
            return actions;
        }
        // After a temporary clamp (small window), the preferred width comes
        // back as soon as it fits again.
        if plan.playlist_width.max >= self.width && !ui.input(|input| input.pointer.any_down()) {
            layout::restore_preferred_width(ui.ctx(), "playlist", self.width);
        }
        let panel = egui::Panel::right("playlist")
            // Restored from the config, never below the action row.
            .default_size(plan.playlist_width.clamp(self.width))
            // Never narrower than the action button row: it must stay on one
            // line (measured by the panel itself).
            .min_size(plan.playlist_width.min)
            // Never wider than the video floor allows.
            .max_size(plan.playlist_width.max)
            .resizable(true);
        self.panel.hover_image = hover_image;
        self.panel.filmstrip = filmstrip;
        self.panel.smooth_scroll =
            settings.bool_setting(crate::settings::keys::PLAYLIST_SMOOTH_SCROLL);
        let shown = panel.show(ui, |ui| {
            let requests = playlist_panel::playlist_panel(
                ui,
                &mut self.playlist,
                &mut self.order,
                &mut self.panel,
                overlay_opacity,
            );
            for request in requests {
                match request {
                    PlaylistRequest::Play(index) => actions.push(DockAction::Play(index)),
                    PlaylistRequest::AddFiles => actions.push(DockAction::AddFiles),
                    PlaylistRequest::Save => actions.push(DockAction::SavePlaylist),
                    PlaylistRequest::Load => actions.push(DockAction::LoadPlaylist),
                    PlaylistRequest::Hide => checkables.playlist = false,
                    PlaylistRequest::Persist => {
                        checkables.repeat = self.order.repeat_mode();
                        checkables.shuffle = self.order.shuffle();
                        self.persist_order_settings(settings);
                    }
                }
            }
        });
        // Remember the width only when the USER dragged the separator: a
        // width change caused by the plan clamping the dock in a small window
        // must not overwrite the saved preference.
        let resizing = ui
            .ctx()
            .read_response(layout::panel_resize_id("playlist"))
            .is_some_and(|response| response.dragged() || response.drag_stopped());
        if resizing {
            let width = shown.response.rect.width().min(plan.playlist_width.max);
            if (width - self.width).abs() > 0.5 {
                self.width = width;
                self.width_changed_at = Some(now);
            }
        }
        actions
    }

    /// Floating expand button drawn over the video while the dock is
    /// collapsed (it reserves no layout space).
    pub(crate) fn show_collapsed_toggle(
        &mut self,
        ui: &mut egui::Ui,
        video_rect: egui::Rect,
        tokens: &Tokens,
        overlay_opacity: f32,
    ) {
        let background =
            control_panel::panel_background(tokens.chrome, PlacementMode::Overlay, overlay_opacity);
        let size = 26.0;
        let margin = layout::COLLAPSE_BUTTON_MARGIN;
        egui::Area::new(egui::Id::new("playlist-toggle"))
            .order(egui::Order::Middle)
            .fixed_pos(egui::pos2(
                video_rect.max.x - margin - size,
                video_rect.min.y + margin,
            ))
            .show(ui.ctx(), |ui| {
                if crate::ui::icons::floating_icon_button(
                    ui,
                    "chevron-left",
                    size,
                    "Expand playlist",
                    background,
                )
                .clicked()
                {
                    self.panel.collapsed = false;
                }
            });
    }
}

fn shuffle_seed() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.subsec_nanos() ^ elapsed.as_secs() as u32)
        .unwrap_or(1)
}

/// Width to persist once a resize has been idle long enough (taken once).
pub(super) fn settled_width(now: Instant, changed_at: Option<Instant>, width: f32) -> Option<f32> {
    let changed_at = changed_at?;
    (now.saturating_duration_since(changed_at) >= Duration::from_millis(500)).then_some(width)
}

#[cfg(test)]
#[path = "../tests/app/playlist.rs"]
mod tests;
