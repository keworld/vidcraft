//! Composition root: `VidCraftApp` (plain struct) and the thin eframe run
//! loop. Menus, toolbars, status bar, video underlay, transport, seek bar and
//! the playlist dock are built from ActionMetadata / pure policy modules.

use std::ffi::{c_void, CStr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::actions::CheckableState;
use crate::input_flow::{self, InputFacts, InputFlow};
use crate::jobs::{JobRequest, JobResult, Jobs};
use crate::library::folder_scan::ScanError;
use crate::library::recent_files::{self, RecentFiles};
use crate::notify::{NotificationCenter, Severity};
use crate::playlist::order::{PlaybackEndReason, PlaybackOrder, RepeatMode};
use crate::playlist::{Playlist, PlaylistItem};
use crate::player::renderer::Renderer;
use crate::player::types::{EndReason, PlaybackState};
use crate::player::{Chapter, Player};
use crate::resume;
use crate::settings::Settings;
use crate::storyboard::service::{StoryboardService, ThumbnailHit as StoryboardHit};
use crate::subtitle::{
    self, SavedChoice, SelectionInput, SubtitlePrefs, SubtitleTrack, VideoSubtitleState,
};
use crate::theme::{self, AppearanceMode, ThemeId, Tokens};
use crate::ui::context_menu::{self, ContextMenuState};
use crate::ui::control_panel::{self, ControlPanelState, PlacementMode};
use crate::ui::dialogs::{self, DialogsState};
use crate::ui::playlist_panel::{self, PlaylistPanelState, PlaylistRequest};
use crate::ui::seek_bar;
use crate::ui::title_bar::TitleBarState;
use crate::ui::video_surface::{ClickGestureRecognizer, Gesture, MouseButton};
use crate::ui_state::{self, UiState, UiValue};

type ProcAddress = Arc<dyn Fn(&CStr) -> *const c_void + Send + Sync>;

/// After releasing a scrub, the thumbnail overlay stays until mpv reports the
/// seek finished (`PLAYBACK_RESTART`), then the video is shown again and
/// playback resumes if it was playing before.
#[derive(Debug, Clone, Copy)]
struct SeekHandoff {
    deadline: Instant,
    resume: bool,
}

impl SeekHandoff {
    /// Safety net only: mpv always reports playback restart after a seek, but
    /// a lost event must not leave the thumbnail covering the video forever.
    const TIMEOUT: Duration = Duration::from_secs(2);

    fn new(now: Instant, resume: bool) -> Self {
        Self {
            deadline: now + Self::TIMEOUT,
            resume,
        }
    }

    /// The overlay can be removed: the seek is finished or time is up.
    /// `seeking` comes from mpv's playback-restart signal, not from
    /// `time-pos` (which jumps to the target before the new frame is drawn).
    fn ready(&self, now: Instant, seeking: bool) -> bool {
        now >= self.deadline || !seeking
    }
}

/// What an open file dialog is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DialogPurpose {
    OpenMedia,
    OpenFolder,
    AddFiles,
    SavePlaylist,
    LoadPlaylist,
    OpenSubtitle,
}

/// Pointer/event data captured from the video surface. It is processed after
/// every panel is drawn so the control-panel rect is exact when filtering
/// events (a click on the panel must never reach the video gestures).
struct VideoInput {
    rect: egui::Rect,
    events: Vec<egui::Event>,
    ctrl: bool,
    pointer: Option<egui::Pos2>,
    layer: egui::LayerId,
    response: egui::Response,
}

/// Plain composition-root struct. `renderer` is declared before `player` so
/// the render context is freed before the mpv handle (render.h requirement).
pub struct VidCraftApp {
    renderer: Option<Renderer>,
    player: Player,
    settings: Settings,
    startup_paths: Vec<String>,
    /// Paths forwarded by later launches in one-instance mode (empty = focus).
    forwarded_paths: Option<std::sync::mpsc::Receiver<Vec<PathBuf>>>,
    checkables: CheckableState,
    notifications: NotificationCenter,
    gl: Option<Arc<glow::Context>>,
    proc_address: Option<ProcAddress>,
    gesture: ClickGestureRecognizer,
    seek_bar: seek_bar::SeekBarState,
    seek_queue: seek_bar::SeekQueue,
    /// Video surface rect of the last frame (tooltip miniature sizing).
    last_video_rect: Option<egui::Rect>,
    /// Width of the video area last frame: a change while the pointer is down
    /// means the user is dragging a panel edge.
    last_video_width: Option<f32>,
    /// Animated play indicator shown while paused.
    pause_indicator: crate::ui::video_surface::PauseIndicator,
    /// Deadline of the held first frame after a media switch: playback is
    /// released when a frame is ready (or the deadline passes).
    pending_autoplay: Option<Instant>,
    /// Playlist dock width, persisted after the user stops dragging it.
    playlist_width: f32,
    playlist_width_changed_at: Option<Instant>,
    /// Play state before a cursor drag paused the file (`Some` while dragging).
    scrub_resume: Option<bool>,
    chapters: Vec<Chapter>,
    resume_offer: Option<f64>,
    resume_check_pending: bool,
    last_resume_save: Instant,
    /// Last decoded thumbnail (tooltip and full-video overlay share it).
    hover_thumbnail: Option<StoryboardHit>,
    /// Thumbnail painted over the whole video surface while scrubbing.
    overlay_thumbnail: Option<StoryboardHit>,
    /// RAM storyboard of the current media (hover is a lookup only).
    storyboard: StoryboardService,
    /// Storyboard generation waits for the duration once the file is loaded.
    storyboard_pending: bool,
    /// Spare storyboard instance for playlist hover previews (one media at a
    /// time, released on mouse leave).
    preview_storyboard: StoryboardService,
    /// Hover preview state machine (one slideshow at a time).
    hover_preview: crate::storyboard::preview::HoverPreview,
    /// Image produced by the hover preview, drawn on the next frame.
    hover_preview_image: Option<crate::storyboard::preview::HoverImage>,
    /// The playing media is touched in the cache LRU periodically so previews
    /// of other files can never evict it as "oldest".
    last_storyboard_touch: Instant,
    /// Fullscreen cursor auto-hide state.
    cursor_autohide: CursorAutohide,
    /// A preload for the current file is waiting for its duration.
    preload_pending: bool,
    /// Waiting for the exact seek before handing the screen back to the video.
    seek_handoff: Option<SeekHandoff>,
    /// Seek requested while nothing was loaded (after the video ended): it is
    /// applied once the reloaded file reports FILE_LOADED.
    pending_seek_after_load: Option<(usize, f64)>,
    ab_loop: Option<crate::ui::seek_bar::AbLoop>,
    zoom: f64,
    title_bar_state: TitleBarState,
    applied_theme: Option<(ThemeId, bool)>,
    tokens: Tokens,
    playlist: Playlist,
    playlist_order: PlaybackOrder,
    recent_files: RecentFiles,
    playlist_panel: PlaylistPanelState,
    jobs: Jobs,
    file_dialog: egui_file_dialog::FileDialog,
    /// Bumped on every file-dialog opening: a fresh egui window id makes it
    /// reopen centered instead of at the last dragged position.
    file_dialog_generation: u64,
    /// Poster preview of the file selected in the file dialog.
    file_preview: crate::ui::file_preview::FilePreview,
    dialog_purpose: Option<DialogPurpose>,
    applied_fullscreen: bool,
    applied_panscan: bool,
    applied_mute: bool,
    applied_always_on_top: bool,
    ui_state: UiState,
    dialogs: DialogsState,
    last_ui_persist: Instant,
    last_window_rect: Option<egui::Rect>,
    window_maximized: bool,
    pause_at_startup: bool,
    context_menu: Option<ContextMenuState>,
    control_panel_state: ControlPanelState,
    /// Per-frame input normalization and focus/shortcut policy.
    input_flow: InputFlow,
    perf: Option<crate::perf::PerfRecorder>,
    subtitle_prefs: SubtitlePrefs,
    subtitle_tracks: Vec<SubtitleTrack>,
    subtitle_video_key: Option<String>,
    subtitle_state: VideoSubtitleState,
    subtitle_generation: u64,
    subtitle_refresh: bool,
    applied_subtitle_visible: bool,
    subtitle_margin_offset: i64,
}

/// Zoom factor per step (source `DisplayController::kZoomStep`).
/// How long a media switch may hold its first frame before starting anyway.
const AUTOPLAY_WAIT: Duration = Duration::from_millis(1000);

/// The held first frame is released when a frame is ready or time is up.
fn autoplay_ready(frame_ready: bool, now: Instant, deadline: Instant) -> bool {
    frame_ready || now >= deadline
}

/// When storyboard is disabled, dragging the seek thumb previews by keyframe
/// seek (handled by caller). Returns the target time to request, if any.
fn drag_preview_target(
    storyboard_enabled: bool,
    dragging: bool,
    preview: Option<f64>,
) -> Option<f64> {
    if storyboard_enabled || !dragging {
        return None;
    }
    preview
}

/// Cursor auto-hide in fullscreen: the pointer disappears after 3 s without
/// movement and comes back on the next move.
#[derive(Debug, Default)]
struct CursorAutohide {
    last_pos: Option<egui::Pos2>,
    last_move: Option<Instant>,
    hidden: bool,
}

impl CursorAutohide {
    const IDLE: Duration = Duration::from_secs(3);

    /// Feed one frame. Returns `Some(visible)` when the cursor visibility must
    /// change, and how long until `update` must run again (so the hide fires
    /// without any input event).
    fn update(
        &mut self,
        now: Instant,
        pointer: Option<egui::Pos2>,
        fullscreen: bool,
    ) -> (Option<bool>, Option<Duration>) {
        if !fullscreen {
            self.last_pos = pointer;
            self.last_move = None;
            if self.hidden {
                self.hidden = false;
                return (Some(true), None);
            }
            return (None, None);
        }
        if pointer != self.last_pos {
            self.last_pos = pointer;
            self.last_move = Some(now);
            let shown = if self.hidden {
                self.hidden = false;
                Some(true)
            } else {
                None
            };
            // Schedule the hide even if nothing else repaints.
            return (shown, Some(Self::IDLE));
        }
        let last_move = match self.last_move {
            Some(last) => last,
            None => {
                self.last_move = Some(now);
                now
            }
        };
        let elapsed = now.saturating_duration_since(last_move);
        if !self.hidden && elapsed >= Self::IDLE {
            self.hidden = true;
            return (Some(false), None);
        }
        if self.hidden {
            (None, None)
        } else {
            (None, Some(Self::IDLE.saturating_sub(elapsed)))
        }
    }
}

/// The P indicator belongs to a deliberate pause: not while a media switch
/// holds its first frame, and not at the end of a file.
fn shows_pause_indicator(pending_autoplay: bool, idle: bool, paused: bool) -> bool {
    !pending_autoplay && !idle && paused
}

const ZOOM_STEP: f64 = 1.25;
/// Bounds of the zoom factor (1.0 = fit).
const ZOOM_RANGE: std::ops::RangeInclusive<f64> = 0.25..=8.0;

fn shuffle_seed() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.subsec_nanos() ^ elapsed.as_secs() as u32)
        .unwrap_or(1)
}

impl VidCraftApp {
    pub fn new(settings: Settings, mut player: Player) -> Self {
        // Restore the persisted UI state into the live widgets/player.
        let ui_state = UiState::load(&settings);
        let _ = player.set_volume(ui_state.int(ui_state::VOLUME) as i32);
        let _ = player.set_mute(ui_state.bool(ui_state::MUTE));
        let _ = player.set_speed(ui_state.double(ui_state::SPEED));
        let mut checkables = CheckableState::new();
        checkables.mute = ui_state.bool(ui_state::MUTE);
        checkables.toolbars = ui_state.bool(ui_state::TOOLBARS_VISIBLE);
        checkables.playlist = ui_state.bool(ui_state::PLAYLIST_VISIBLE);
        checkables.menu_bar = ui_state.bool(ui_state::MENU_BAR_VISIBLE);
        checkables.minimal_mode = ui_state.bool(ui_state::MINIMAL_MODE);
        checkables.fullscreen = ui_state.bool(ui_state::FULLSCREEN);
        checkables.panscan = ui_state.bool(ui_state::PANSCAN);
        checkables.always_on_top = ui_state.bool(ui_state::ALWAYS_ON_TOP);

        let mut playlist_order = PlaybackOrder::new(shuffle_seed());
        let repeat =
            RepeatMode::from_i32(ui_state.int(ui_state::REPEAT_MODE) as i32)
                .unwrap_or(RepeatMode::Off);
        playlist_order.set_repeat_mode(repeat);
        let shuffle = ui_state.bool(ui_state::SHUFFLE);
        playlist_order.set_shuffle(shuffle);
        playlist_order
            .set_stop_after_current(ui_state.bool(ui_state::STOP_AFTER_CURRENT));
        checkables.repeat = repeat;
        checkables.shuffle = shuffle;

        let recent_files =
            RecentFiles::from_setting(settings.get(recent_files::SETTINGS_KEY).unwrap_or(""));
        let file_dialog = egui_file_dialog::FileDialog::with_file_system(
            // Only labelled data/video mounts - never the system drive.
            crate::ui::file_devices::VidCraftFileSystem::shared(),
        )
            .title("VidCraft")
            .add_file_filter_extensions(
                "Media",
                crate::library::media_types::EXTENSIONS.to_vec(),
            )
            .default_file_filter("Media")
            .add_file_filter_extensions("Playlist", vec!["m3u", "m3u8"])
            .add_file_filter_extensions("Subtitle", crate::subtitle::EXTENSIONS.to_vec())
            .add_save_extension("Playlist", "m3u8")
            .default_save_extension("Playlist");

        // Preview width is persisted (Ctrl+wheel zoom in the playlist).
        let playlist_panel = PlaylistPanelState::with_preview_width(
            settings
                .get_f64("playlist/previewWidth")
                .map(|width| width as f32),
        );
        // Dock width: restored at startup, saved after the drag.
        let playlist_width = settings.get_f64("playlist/width").unwrap_or(260.0) as f32;
        // Persistent storyboard cache (2 GiB SQLite, LRU): reopening a video
        // restores its thumbnails instead of decoding them again. Failures
        // only disable the cache, never playback.
        let mut storyboard = StoryboardService::new();
        storyboard.set_cache(crate::storyboard::cache::StoryboardCache::open_default());
        let storyboard_threads = settings
            .get_int("storyboard/threads")
            .unwrap_or(1)
            .max(1) as usize;
        storyboard.set_threads(storyboard_threads);

        let applied_mute = checkables.mute;
        // Subtitle style/language are global; track/delay/encoding are applied
        // per video once mpv reports FILE_LOADED.
        let subtitle_prefs = SubtitlePrefs::load(&settings);
        let _ = player.configure_subtitle_defaults();
        let _ = player.apply_subtitle_prefs(&subtitle_prefs);
        // The window starts unfullscreen unless run() restores it, so let the
        // first frame apply a persisted fullscreen preference.
        let applied_fullscreen = false;
        let applied_panscan = checkables.panscan;
        let applied_always_on_top = checkables.always_on_top;
        Self {
            renderer: None,
            player,
            settings,
            startup_paths: Vec::new(),
            forwarded_paths: None,
            checkables,
            notifications: NotificationCenter::new(),
            gl: None,
            proc_address: None,
            gesture: ClickGestureRecognizer::new(),
            seek_bar: seek_bar::SeekBarState::default(),
            seek_queue: seek_bar::SeekQueue::default(),
            last_video_rect: None,
            last_video_width: None,
            pause_indicator: Default::default(),
            pending_autoplay: None,
            playlist_width,
            playlist_width_changed_at: None,
            scrub_resume: None,
            chapters: Vec::new(),
            resume_offer: None,
            resume_check_pending: false,
            last_resume_save: Instant::now(),
            hover_thumbnail: None,
            overlay_thumbnail: None,
            storyboard,
            preview_storyboard: {
                let mut preview = StoryboardService::new();
                preview.set_cache(crate::storyboard::cache::StoryboardCache::open_default());
                preview.set_threads(storyboard_threads);
                preview
            },
            storyboard_pending: false,
            hover_preview: crate::storyboard::preview::HoverPreview::new(),
            hover_preview_image: None,
            last_storyboard_touch: Instant::now(),
            cursor_autohide: CursorAutohide::default(),
            preload_pending: false,
            seek_handoff: None,
            pending_seek_after_load: None,
            ab_loop: None,
            zoom: 1.0,
            title_bar_state: TitleBarState::default(),
            applied_theme: None,
            tokens: theme::tokens_for(ThemeId::ProMedium),
            playlist: Playlist::new(),
            playlist_order,
            recent_files,
            playlist_panel,
            jobs: Jobs::new(),
            file_dialog,
            file_dialog_generation: 0,
            file_preview: Default::default(),
            dialog_purpose: None,
            applied_fullscreen,
            applied_panscan,
            applied_mute,
            applied_always_on_top,
            ui_state,
            dialogs: DialogsState::default(),
            last_ui_persist: Instant::now(),
            last_window_rect: None,
            window_maximized: false,
            pause_at_startup: false,
            context_menu: None,
            control_panel_state: ControlPanelState::default(),
            input_flow: InputFlow::default(),
            perf: crate::perf::PerfRecorder::from_env(),
            subtitle_prefs,
            subtitle_tracks: Vec::new(),
            subtitle_video_key: None,
            subtitle_state: VideoSubtitleState::default(),
            subtitle_generation: 0,
            subtitle_refresh: false,
            applied_subtitle_visible: true,
            subtitle_margin_offset: 0,
        }
    }

    /// Startup flags from the environment/CLI (`PV_PAUSE`).
    pub fn with_startup_flags(mut self, pause_at_startup: bool) -> Self {
        self.pause_at_startup = pause_at_startup;
        self
    }

    pub fn with_paths(mut self, paths: Vec<String>) -> Self {
        self.startup_paths = paths;
        self
    }

    /// Receiver of paths forwarded by later launches (one-instance mode).
    pub fn with_forwarded_paths(
        mut self,
        forwarded: Option<std::sync::mpsc::Receiver<Vec<PathBuf>>>,
    ) -> Self {
        self.forwarded_paths = forwarded;
        self
    }

    /// Attach the GL context and proc-address loader supplied by eframe,
    /// then create the mpv render context.
    pub fn attach_gl(&mut self, gl: Option<Arc<glow::Context>>, loader: Option<ProcAddress>) {
        self.gl = gl;
        self.proc_address = loader.clone();
        if self.renderer.is_none() {
            let handle = self.player.raw_handle();
            if !handle.is_null() {
                if let Some(loader) = loader {
                    match Renderer::new(handle, loader) {
                        Ok(renderer) => self.renderer = Some(renderer),
                        Err(status) => {
                            self.notify_error(status.message());
                        }
                    }
                }
            }
        }
    }

    fn notify_error(&mut self, message: impl Into<String>) {
        self.notifications
            .push(message.into(), Severity::Error, Instant::now());
    }

    fn notify_info(&mut self, message: impl Into<String>) {
        self.notifications
            .push(message.into(), Severity::Info, Instant::now());
    }

    // ----- playlist playback --------------------------------------------------

    /// Load and play one playlist item; the order records the new current.
    fn play_playlist_index(&mut self, index: usize) {
        // Remember where the outgoing file was before its state disappears.
        self.save_resume_now();
        let Some(item) = self.playlist.item_at(index) else {
            return;
        };
        let path = item.path.clone();
        let audio_url = item.audio_url.clone();
        let title = item.title.clone();
        match self.player.load(&path, &audio_url) {
            Ok(()) => {
                self.playlist.set_current_index(Some(index));
                self.playlist_order
                    .on_current_changed(index as i32, self.playlist.len() as i32);
                // Hold the first frame before starting: unpausing right after
                // loadfile played audio before the picture and skipped the
                // first frames. Released in update() once a frame is ready
                // (or after AUTOPLAY_WAIT); an explicit play/pause wins.
                let _ = self.player.pause();
                self.pending_autoplay = Some(Instant::now() + AUTOPLAY_WAIT);
                if self.recent_files.add(&path) {
                    self.persist_recent();
                }
                self.notify_info(format!("Playing {title}"));
            }
            Err(status) => self.notify_error(status.message()),
        }
    }

    fn play_next(&mut self, reason: PlaybackEndReason) {
        if self.playlist.current_index_i32() < 0 {
            if !self.playlist.is_empty() {
                self.play_playlist_index(0);
            }
            return;
        }
        let next = self.playlist_order.next(
            self.playlist.current_index_i32(),
            self.playlist.len() as i32,
            reason,
        );
        if let Some(index) = next {
            self.play_playlist_index(index as usize);
        }
    }

    fn play_previous(&mut self) {
        if self.playlist.current_index_i32() < 0 {
            if !self.playlist.is_empty() {
                self.play_playlist_index(0);
            }
            return;
        }
        let previous = self.playlist_order.previous(
            self.playlist.current_index_i32(),
            self.playlist.len() as i32,
            self.player.position(),
        );
        match previous {
            Some(index) if index == self.playlist.current_index_i32() => {
                let _ = self.player.seek_absolute(0.0, false);
            }
            Some(index) => self.play_playlist_index(index as usize),
            None => {}
        }
    }

    fn handle_end_of_file(&mut self) {
        match self.player.take_end_reason() {
            Some(EndReason::Eof) => {
                // A finished video has nothing to resume. The last saved
                // position can be below the 95 % cutoff (the save tick may
                // have stopped before the end), so without this an already
                // watched video would reopen near its end.
                self.forget_resume_for_current();
                self.play_next(PlaybackEndReason::EndOfFile);
            }
            Some(EndReason::Error) => self.notify_error("Playback failed"),
            _ => {}
        }
    }

    /// Drop the stored resume position of the current media (it was
    /// finished, not interrupted).
    fn forget_resume_for_current(&mut self) {
        self.resume_offer = None;
        let Some(path) = self.current_media_path() else {
            return;
        };
        if resume::clear(&mut self.settings, Path::new(&path)) {
            let _ = self.settings.save();
        }
    }

    // ----- files, folders and jobs --------------------------------------------

    /// Append paths (folders are scanned) and return the playlist indexes
    /// they resolve to, in order. A file already in the playlist resolves to
    /// its existing item instead of being added twice.
    fn append_paths(&mut self, paths: Vec<PathBuf>) -> Vec<usize> {
        let mut targets = Vec::new();
        for path in paths {
            if path.is_dir() {
                self.start_scan(path.to_string_lossy().into_owned(), false);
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

    fn open_paths(&mut self, paths: Vec<PathBuf>, play_first: bool) {
        let added = self.append_paths(paths);
        if play_first {
            if let Some(index) = added.first() {
                self.play_playlist_index(*index);
            }
        }
    }

    /// Append paths and start the newest (last added) item.
    fn open_paths_play_newest(&mut self, paths: Vec<PathBuf>) {
        let added = self.append_paths(paths);
        if let Some(index) = added.last() {
            self.play_playlist_index(*index);
        }
    }

    fn start_scan(&mut self, folder: String, replace: bool) {
        let recursive = self.settings.get_bool("scanRecursive").unwrap_or(false);
        self.jobs.spawn(JobRequest::ScanFolder {
            folder,
            recursive,
            replace,
        });
    }

    /// Leave fullscreen before showing a dialog: fullscreen may only show the
    /// video, the control panel and the right-click menu. Stored preferences
    /// are untouched and apply again when fullscreen is re-entered.
    fn leave_fullscreen_for_dialog(&mut self, ctx: &egui::Context) {
        if self.checkables.fullscreen {
            self.checkables.fullscreen = false;
            self.applied_fullscreen = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
    }

    fn open_dialog(&mut self, purpose: DialogPurpose, ctx: &egui::Context) {
        self.leave_fullscreen_for_dialog(ctx);
        self.dialog_purpose = Some(purpose);
        // Fresh window id per opening: it always reopens centered, never at
        // the position it was dragged to last time.
        self.file_dialog_generation = self.file_dialog_generation.wrapping_add(1);
        self.file_dialog.config_mut().id = Some(egui::Id::new((
            "file-dialog",
            self.file_dialog_generation,
        )));
        match purpose {
            DialogPurpose::OpenMedia | DialogPurpose::LoadPlaylist | DialogPurpose::OpenSubtitle => {
                self.file_dialog.pick_file()
            }
            DialogPurpose::OpenFolder => self.file_dialog.pick_directory(),
            DialogPurpose::AddFiles => self.file_dialog.pick_multiple(),
            DialogPurpose::SavePlaylist => self.file_dialog.save_file(),
        }
    }

    fn pump_file_dialog(&mut self, ctx: &egui::Context) {
        if self.dialog_purpose.is_none() {
            return;
        }
        // Each opening has a fresh window id, so this default centers it; the
        // user can still drag it while it is open.
        let config = self.file_dialog.config_mut();
        let size = config.default_size;
        config.default_pos = Some(ctx.content_rect().center() - size / 2.0);
        // Optional poster preview of the selected file (Dolphin's cached
        // video thumbnails, decoded locally).
        if self.settings.get_bool("fileDialog/showPreviews").unwrap_or(true) {
            self.file_dialog.set_right_panel_width(260.0);
        } else {
            self.file_dialog.clear_right_panel_width();
        }
        let preview = &mut self.file_preview;
        let mut right_panel = |ui: &mut egui::Ui, dialog: &mut egui_file_dialog::FileDialog| {
            preview.show(ui, dialog.selected_entry());
        };
        self.file_dialog
            .update_with_right_panel_ui(ctx, &mut right_panel);
        // Escape / the window's close button leaves the dialog Closed with
        // nothing picked. Keep the purpose then and every shortcut stays
        // blocked for the rest of the session.
        if file_dialog_finished(self.file_dialog.state()) {
            self.dialog_purpose = None;
            return;
        }
        let single = self.file_dialog.take_picked();
        let multiple = self.file_dialog.take_picked_multiple();
        let Some(purpose) = self.dialog_purpose else {
            return;
        };
        match purpose {
            DialogPurpose::OpenMedia => {
                if let Some(path) = single {
                    self.dialog_purpose = None;
                    self.open_paths(vec![path], true);
                }
            }
            DialogPurpose::AddFiles => {
                if let Some(paths) = multiple {
                    self.dialog_purpose = None;
                    self.open_paths(paths, false);
                }
            }
            DialogPurpose::OpenFolder => {
                if let Some(path) = single {
                    self.dialog_purpose = None;
                    self.start_scan(path.to_string_lossy().into_owned(), true);
                }
            }
            DialogPurpose::OpenSubtitle => {
                if let Some(path) = single {
                    self.dialog_purpose = None;
                    self.add_external_subtitle(&path);
                }
            }
            DialogPurpose::LoadPlaylist => {
                if let Some(path) = single {
                    self.dialog_purpose = None;
                    self.jobs.spawn(JobRequest::LoadPlaylist {
                        path: path.to_string_lossy().into_owned(),
                    });
                }
            }
            DialogPurpose::SavePlaylist => {
                if let Some(mut path) = single {
                    self.dialog_purpose = None;
                    if path.extension().is_none() {
                        path.set_extension("m3u8");
                    }
                    self.jobs.spawn(JobRequest::SavePlaylist {
                        path: path.to_string_lossy().into_owned(),
                        items: self.playlist.items().to_vec(),
                    });
                }
            }
        }
    }

    fn pump_jobs(&mut self) {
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
                            let current = self
                                .playlist
                                .current_item()
                                .map(|item| item.path.clone())
                                .unwrap_or_default();
                            self.playlist.replace_items(items, &current);
                            if !self.playlist.is_empty() {
                                let index = self.playlist.current_index().unwrap_or(0);
                                self.play_playlist_index(index);
                            }
                        } else if !items.is_empty() {
                            let row = self.playlist.len();
                            self.playlist.insert_items(row, items);
                        }
                        self.notify_info(format!("Scanned {folder}"));
                    }
                    Err(ScanError::Cancelled) => {}
                    Err(ScanError::Io(message)) => self.notify_error(message),
                },
                JobResult::PlaylistLoaded { path, result } => match result {
                    Ok(items) => {
                        let current = self
                            .playlist
                            .current_item()
                            .map(|item| item.path.clone())
                            .unwrap_or_default();
                        self.playlist.replace_items(items, &current);
                        self.notify_info(format!("Loaded playlist {path}"));
                    }
                    Err(message) => self.notify_error(message),
                },
                JobResult::PlaylistSaved { path, result } => match result {
                    Ok(()) => self.notify_info(format!("Saved playlist {path}")),
                    Err(message) => self.notify_error(message),
                },
            }
        }
    }

    // ----- action commands ----------------------------------------------------

    fn run_commands(&mut self, ctx: &egui::Context) {
        for command in self.checkables.take_commands() {
            match command.as_str() {
                "playback.playPause" => {
                    self.toggle_play_pause();
                }
                "playback.previous" => self.play_previous(),
                "playback.next" => self.play_next(PlaybackEndReason::Manual),
                "playback.stop" => {
                    let _ = self.player.stop();
                }
                "playback.seekMinus10" => {
                    let _ = self.player.seek_relative(-10.0, false);
                }
                "playback.seekPlus10" => {
                    let _ = self.player.seek_relative(10.0, false);
                }
                "playback.seekBack5" => self.seek_by(-5.0),
                "playback.seekForward5" => self.seek_by(5.0),
                "playback.seekBack1" => self.seek_by(-1.0),
                "playback.seekForward1" => self.seek_by(1.0),
                "playback.seekStart" => self.seek_to_exact(0.0),
                "playback.seekEnd" => self.seek_to_exact(self.player.duration()),
                "playback.frameBack" => self.frame_step(false),
                "playback.frameForward" => self.frame_step(true),
                "playback.chapterPrev" => {
                    let _ = self.player.seek_chapter(-1);
                }
                "playback.chapterNext" => {
                    let _ = self.player.seek_chapter(1);
                }
                "playback.abLoop" => self.cycle_ab(),
                "audio.volumeUp" => self.step_volume(1),
                "audio.volumeDown" => self.step_volume(-1),
                "subtitle.next" => {
                    let _ = self.player.cycle_subtitle(true);
                    let sid = self.player.subtitle_id();
                    self.select_subtitle_track(sid);
                }
                "subtitle.previous" => {
                    let _ = self.player.cycle_subtitle(false);
                    let sid = self.player.subtitle_id();
                    self.select_subtitle_track(sid);
                }
                "subtitle.delayMinus" => self.adjust_subtitle_delay(-100),
                "subtitle.delayPlus" => self.adjust_subtitle_delay(100),
                "subtitle.delayReset" => {
                    let current = (self.player.subtitle_delay() * 1000.0).round() as i64;
                    self.adjust_subtitle_delay(-current);
                }
                "subtitle.fontSizeUp" => self.change_subtitle_font_size(0.5),
                "subtitle.fontSizeDown" => self.change_subtitle_font_size(-0.5),
                "subtitle.openFile" => self.open_dialog(DialogPurpose::OpenSubtitle, ctx),
                "playlist.show" => self.checkables.playlist = !self.checkables.playlist,
                "file.openFile" => self.open_dialog(DialogPurpose::OpenMedia, ctx),
                "file.openFolder" => self.open_dialog(DialogPurpose::OpenFolder, ctx),
                "file.savePlaylist" => self.open_dialog(DialogPurpose::SavePlaylist, ctx),
                "file.openRecent" => {
                    // The menu is a submenu; as a shortcut it opens the most
                    // recent file.
                    if let Some(path) = self.recent_files.paths().first().cloned() {
                        self.open_paths(vec![PathBuf::from(path)], true);
                    }
                }
                "file.exit" => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                "playback.speedUp" => self.set_speed(self.player.speed() + 0.25),
                "playback.speedDown" => self.set_speed(self.player.speed() - 0.25),
                "playback.speedReset" => self.set_speed(1.0),
                "video.zoomFit" => self.reset_zoom(),
                "video.zoomIn" => self.set_zoom(self.zoom * ZOOM_STEP),
                "video.zoomOut" => self.set_zoom(self.zoom / ZOOM_STEP),
                "video.aspectAuto" => {
                    let _ = self.player.set_video_aspect("auto");
                }
                "video.aspect16x9" => {
                    let _ = self.player.set_video_aspect("16:9");
                }
                "video.aspect4x3" => {
                    let _ = self.player.set_video_aspect("4:3");
                }
                "video.rotate0" => {
                    let _ = self.player.set_video_rotate(0);
                }
                "video.rotate90" => {
                    let _ = self.player.set_video_rotate(90);
                }
                "playback.abSetA" => {
                    let a = self.player.position();
                    self.set_ab_a(a);
                }
                "playback.abSetB" => {
                    let b = self.player.position();
                    self.set_ab_b(b);
                }
                "playback.abClear" => {
                    self.ab_loop = None;
                    let _ = self.player.set_ab_loop(0.0, 0.0, true);
                    self.notify_info("A-B loop cleared");
                }
                "file.openUrl" => {
                    self.leave_fullscreen_for_dialog(ctx);
                    dialogs::open_url(&mut self.dialogs);
                }
                "playlist.add" => self.open_dialog(DialogPurpose::AddFiles, ctx),
                "playlist.remove" => {
                    if let Some(index) = self.playlist_panel.selected.take() {
                        let _ = self.playlist.remove_rows(index, 1);
                    } else if let Some(index) = self.playlist.current_index() {
                        let _ = self.playlist.remove_rows(index, 1);
                    }
                }
                "playlist.clear" => self.playlist.clear(),
                "playlist.sort" => {
                    let _ = self.playlist.sort_items(
                        self.playlist_panel.sort_mode,
                        self.playlist_panel.sort_ascending,
                    );
                }
                "tools.customizeToolbar" => {
                    self.leave_fullscreen_for_dialog(ctx);
                    dialogs::open_toolbar_customization(&mut self.dialogs);
                }
                "tools.preferences" => {
                    self.leave_fullscreen_for_dialog(ctx);
                    dialogs::open_preferences(&mut self.dialogs, &self.settings);
                }
                "help.shortcuts" => {
                    self.leave_fullscreen_for_dialog(ctx);
                    dialogs::open_shortcuts(&mut self.dialogs);
                }
                "help.about" => {
                    self.leave_fullscreen_for_dialog(ctx);
                    dialogs::open_about(&mut self.dialogs);
                }
                "recent.clear" => {
                    if self.recent_files.clear() {
                        self.persist_recent();
                    }
                }
                "reset.uiLayout" => {
                    self.ui_state.reset_ui();
                    self.ui_state.save(&mut self.settings);
                    let _ = self.settings.save();
                    self.pull_ui_state();
                }
                other => {
                    if other == "subtitle.off" {
                        self.select_subtitle_track(None);
                    } else if let Some(id) = other.strip_prefix("subtitle.sid:") {
                        if let Ok(id) = id.parse::<i64>() {
                            self.select_subtitle_track(Some(id));
                        }
                    } else if let Some(encoding) = other.strip_prefix("subtitle.encoding:") {
                        self.set_subtitle_encoding(encoding);
                    } else if let Some(path) = other.strip_prefix("open:") {
                        self.open_paths(vec![PathBuf::from(path)], true);
                    }
                }
            }
        }
    }

    fn step_volume(&mut self, direction: i32) {
        let step = self.settings.get_int("audio/volumeStep").unwrap_or(5) as i32;
        let volume = (self.player.volume() + direction * step).clamp(0, 100);
        let _ = self.player.set_volume(volume);
        self.settings.set("volume", volume);
        let _ = self.settings.save();
    }

    fn set_speed(&mut self, speed: f64) {
        let speed = speed.clamp(0.25, 4.0);
        let _ = self.player.set_speed(speed);
        self.settings.set("speed", speed);
        let _ = self.settings.save();
        self.notify_info(format!("Speed {speed:.2}x"));
    }

    fn set_zoom(&mut self, zoom: f64) {
        self.zoom = zoom.clamp(*ZOOM_RANGE.start(), *ZOOM_RANGE.end());
        let _ = self.player.set_video_zoom(self.zoom);
        self.gesture.set_zoomed(self.zoom > 1.0);
    }

    fn reset_zoom(&mut self) {
        self.zoom = 1.0;
        let _ = self.player.set_video_zoom(1.0);
        let _ = self.player.set_video_pan(0.0, 0.0);
        self.gesture.set_zoomed(false);
        self.checkables.panscan = false;
        let _ = self.player.set_panscan(false);
    }

    /// Set A: mark it on the seek bar (and drop any previous B).
    fn set_ab_a(&mut self, a: f64) {
        self.ab_loop = Some(crate::ui::seek_bar::AbLoop { a, b: None });
        let _ = self.player.set_ab_loop(0.0, 0.0, true);
        self.notify_info(format!(
            "A = {} (set B next)",
            crate::ui::seek_bar::format_time(a)
        ));
    }

    /// Set B: mark it, jump back to A and loop (mpv's ab-loop does the loop).
    fn set_ab_b(&mut self, b: f64) {
        let Some(ab) = self.ab_loop else {
            self.notify_error("Set A before B");
            return;
        };
        if b <= ab.a {
            self.notify_error("B must be after A");
            return;
        }
        self.ab_loop = Some(crate::ui::seek_bar::AbLoop {
            a: ab.a,
            b: Some(b),
        });
        let _ = self.player.set_ab_loop(ab.a, b, false);
        let _ = self.player.seek_absolute(ab.a, false);
        let _ = self.player.play();
        self.notify_info(format!(
            "A-B loop {}-{}",
            crate::ui::seek_bar::format_time(ab.a),
            crate::ui::seek_bar::format_time(b)
        ));
    }

    /// Keep checkable toggles in sync with the player and the playback order.
    fn sync_checkable_effects(&mut self, ctx: &egui::Context) {
        if self.checkables.fullscreen != self.applied_fullscreen {
            self.applied_fullscreen = self.checkables.fullscreen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(
                self.checkables.fullscreen,
            ));
        }
        if self.checkables.mute != self.applied_mute {
            self.applied_mute = self.checkables.mute;
            let _ = self.player.set_mute(self.checkables.mute);
            self.settings.set("mute", self.checkables.mute);
            let _ = self.settings.save();
        }
        if self.checkables.subtitle_visible != self.applied_subtitle_visible {
            self.applied_subtitle_visible = self.checkables.subtitle_visible;
            let visible = self.checkables.subtitle_visible;
            let _ = self.player.set_subtitle_visibility(visible);
            if visible && self.player.subtitle_id().is_none() {
                let _ = self.player.cycle_subtitle(true);
            }
            if visible {
                if let Some(sid) = self.player.subtitle_id() {
                    let key = self
                        .subtitle_tracks
                        .iter()
                        .find(|track| track.id == sid)
                        .map(SubtitleTrack::key)
                        .unwrap_or_else(|| format!("embedded:{sid}"));
                    self.subtitle_state.choice = SavedChoice::Track;
                    self.subtitle_state.track_key = key;
                } else {
                    self.subtitle_state.choice = SavedChoice::None;
                    self.subtitle_state.track_key.clear();
                }
            } else {
                self.subtitle_state.choice = SavedChoice::Off;
                self.subtitle_state.track_key.clear();
            }
            self.persist_subtitle_state();
            self.subtitle_refresh = true;
        }
        if self.checkables.panscan != self.applied_panscan {
            self.applied_panscan = self.checkables.panscan;
            let _ = self.player.set_panscan(self.checkables.panscan);
        }
        if self.checkables.always_on_top != self.applied_always_on_top {
            self.applied_always_on_top = self.checkables.always_on_top;
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                if self.checkables.always_on_top {
                    egui::WindowLevel::AlwaysOnTop
                } else {
                    egui::WindowLevel::Normal
                },
            ));
        }
        if self.playlist_order.repeat_mode() != self.checkables.repeat {
            self.playlist_order.set_repeat_mode(self.checkables.repeat);
        }
        if self.playlist_order.shuffle() != self.checkables.shuffle {
            self.playlist_order.set_shuffle(self.checkables.shuffle);
        }
        self.persist_order_settings();
    }

    fn persist_order_settings(&mut self) {
        let repeat = self.playlist_order.repeat_mode().as_i32();
        if self.settings.get_int("playlist/repeatMode") != Some(i64::from(repeat)) {
            self.settings.set("playlist/repeatMode", repeat);
            let _ = self.settings.save();
        }
        let shuffle = self.playlist_order.shuffle();
        if self.settings.get_bool("playlist/shuffle") != Some(shuffle) {
            self.settings.set("playlist/shuffle", shuffle);
            let _ = self.settings.save();
        }
    }

    fn persist_recent(&mut self) {
        self.settings
            .set(recent_files::SETTINGS_KEY, self.recent_files.to_setting());
        let _ = self.settings.save();
    }

    /// Push the live app state into the UI-state registry.
    fn sync_ui_state(&mut self) {
        let checkables = &self.checkables;
        let order = &self.playlist_order;
        let volume = self.player.volume();
        let speed = self.player.speed();
        let state = &mut self.ui_state;
        state.set(ui_state::TOOLBARS_VISIBLE, UiValue::Bool(checkables.toolbars));
        state.set(ui_state::PLAYLIST_VISIBLE, UiValue::Bool(checkables.playlist));
        state.set(ui_state::MENU_BAR_VISIBLE, UiValue::Bool(checkables.menu_bar));
        state.set(ui_state::MINIMAL_MODE, UiValue::Bool(checkables.minimal_mode));
        state.set(ui_state::FULLSCREEN, UiValue::Bool(checkables.fullscreen));
        state.set(ui_state::ALWAYS_ON_TOP, UiValue::Bool(checkables.always_on_top));
        state.set(ui_state::PANSCAN, UiValue::Bool(checkables.panscan));
        state.set(ui_state::MUTE, UiValue::Bool(checkables.mute));
        state.set(
            ui_state::REPEAT_MODE,
            UiValue::Int(i64::from(order.repeat_mode().as_i32())),
        );
        state.set(ui_state::SHUFFLE, UiValue::Bool(order.shuffle()));
        state.set(ui_state::STOP_AFTER_CURRENT, UiValue::Bool(order.stop_after_current()));
        state.set(ui_state::VOLUME, UiValue::Int(i64::from(volume)));
        state.set(ui_state::SPEED, UiValue::Double(speed));
    }

    /// Apply registry values back to the live widgets/player (UI reset).
    fn pull_ui_state(&mut self) {
        let state = &self.ui_state;
        self.checkables.toolbars = state.bool(ui_state::TOOLBARS_VISIBLE);
        self.checkables.playlist = state.bool(ui_state::PLAYLIST_VISIBLE);
        self.checkables.menu_bar = state.bool(ui_state::MENU_BAR_VISIBLE);
        self.checkables.minimal_mode = state.bool(ui_state::MINIMAL_MODE);
        self.checkables.fullscreen = state.bool(ui_state::FULLSCREEN);
        self.checkables.always_on_top = state.bool(ui_state::ALWAYS_ON_TOP);
        self.checkables.panscan = state.bool(ui_state::PANSCAN);
        self.checkables.mute = state.bool(ui_state::MUTE);
        self.checkables.repeat = RepeatMode::from_i32(state.int(ui_state::REPEAT_MODE) as i32)
            .unwrap_or(RepeatMode::Off);
        self.checkables.shuffle = state.bool(ui_state::SHUFFLE);
        self.playlist_order.set_repeat_mode(self.checkables.repeat);
        self.playlist_order.set_shuffle(self.checkables.shuffle);
        self.playlist_order
            .set_stop_after_current(state.bool(ui_state::STOP_AFTER_CURRENT));
        let _ = self.player.set_volume(state.int(ui_state::VOLUME) as i32);
        let _ = self.player.set_mute(self.checkables.mute);
        let _ = self.player.set_speed(state.double(ui_state::SPEED));
    }

    /// Write changed UI state to the settings store at most twice a second
    /// (the source syncs on a 500 ms timer); `on_exit` flushes the rest.
    fn persist_ui_state(&mut self, now: Instant) {
        if now.duration_since(self.last_ui_persist) < Duration::from_millis(500) {
            return;
        }
        self.last_ui_persist = now;
        let mut dirty = self.ui_state.save(&mut self.settings);
        // A Ctrl+wheel zoom of the playlist previews settles into the config.
        if let Some(width) = self.playlist_panel.settled_preview_width(now) {
            self.settings.set("playlist/previewWidth", width);
            dirty = true;
        }
        // Same for the playlist dock width once the drag stops.
        if let Some(width) = settled_width(now, self.playlist_width_changed_at, self.playlist_width)
        {
            self.playlist_width_changed_at = None;
            self.settings.set("playlist/width", width);
            dirty = true;
        }
        if dirty {
            let _ = self.settings.save();
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        });
        if dropped.is_empty() {
            return;
        }
        let mut media = Vec::new();
        for path in dropped {
            if subtitle::is_subtitle_extension(&path) {
                self.add_external_subtitle(&path);
            } else {
                media.push(path);
            }
        }
        if !media.is_empty() {
            if self.settings.get_bool("multiInstance").unwrap_or(true) {
                self.open_paths(media, true);
            } else {
                // One-window mode: keep what is playing and switch to the
                // newest dropped video.
                self.open_paths_play_newest(media);
            }
        }
    }

    fn handle_startup_path(&mut self) {
        if !self.startup_paths.is_empty() {
            let paths: Vec<PathBuf> = self.startup_paths.drain(..).map(PathBuf::from).collect();
            self.open_paths(paths, true);
            // PV_PAUSE applies once the startup file is loaded.
            if self.pause_at_startup {
                self.pause_at_startup = false;
                self.pending_autoplay = None;
                let _ = self.player.pause();
            }
        }
    }

    /// Paths forwarded by a later launch in one-instance mode: add them to the
    /// playlist and play the newest one in this window.
    fn poll_forwarded_paths(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.forwarded_paths.as_ref() else {
            return;
        };
        let mut messages = Vec::new();
        while let Ok(message) = receiver.try_recv() {
            messages.push(message);
        }
        for paths in messages {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            if !paths.is_empty() {
                self.open_paths_play_newest(paths);
            }
        }
    }

    // ----- control panel ------------------------------------------------------

    /// Contents shared by the stacked panel and the overlay area: the seek bar
    /// above the transport row, then volume/mute handling.
    fn control_panel_contents(&mut self, ui: &mut egui::Ui, now: Instant, facts: InputFacts) {
        let duration = self.player.duration();
        let known = duration.is_finite() && duration > 0.0;
        let seekable = self.player.is_seekable();
        let enabled = known && seekable;
        let disabled_hint = if !known {
            "Unknown duration"
        } else if !seekable {
            "This file cannot be seeked"
        } else {
            ""
        };
        let config = self.seek_config();
        let panel_rect = self.control_panel_state.last_panel_rect();
        let chapters: Vec<seek_bar::ChapterMark> = self
            .chapters
            .iter()
            .map(|chapter| seek_bar::ChapterMark {
                time: chapter.time,
                title: chapter.title.clone(),
            })
            .collect();
        // While dragging the thumb follows the pointer and engine updates are
        // ignored (spec C2); pending shortcuts show their target too.
        let display_position = self
            .seek_bar
            .preview()
            .or_else(|| self.seek_queue.target())
            .or_else(|| {
                pending_seek_target(self.pending_seek_after_load, self.playlist.current_index())
            })
            .unwrap_or_else(|| self.player.position());
        let show_remaining = self.ui_state.bool(ui_state::SHOW_REMAINING);
        // Hover thumbnail for the position under the pointer, resolved before
        // the bar paints: the image drawn this frame matches this frame's
        // cursor (no one-frame lag) and a click commits exactly what is shown.
        let storyboard_enabled = self.settings.get_bool("storyboard/enabled").unwrap_or(true);
        let hover_time = if enabled {
            self.seek_bar.track_rect().and_then(|rect| {
                ui.input(|input| input.pointer.hover_pos())
                    .filter(|pos| rect.contains(*pos))
                    .map(|pos| seek_bar::target_from_pointer(pos.x, rect, duration))
            })
        } else {
            None
        };
        self.hover_thumbnail = if storyboard_enabled {
            hover_time.and_then(|time| self.storyboard.lookup(ui.ctx(), time))
        } else {
            None
        };
        // WYSIWYG: the hit time is exactly where a click will seek, so it is
        // always the current image.
        let tooltip_image = self
            .hover_thumbnail
            .as_ref()
            .map(|hit| seek_bar::TooltipImage {
                time: hit.time,
                current: true,
                texture: &hit.texture,
            });
        let output = seek_bar::seek_bar_ui_ex(
            ui,
            &mut self.seek_bar,
            seek_bar::SeekBarInput {
                position: display_position,
                duration,
                ab: self.ab_loop,
                chapters: &chapters,
                config,
                enabled,
                disabled_hint: if enabled { None } else { Some(disabled_hint) },
                show_remaining,
                preview_image: tooltip_image,
                video_rect: self.last_video_rect,
                tooltip_bottom: panel_rect.map(|rect| rect.top() - 10.0),
                now,
            },
        );
        // Focus-follows-pointer policy lives in input_flow; the app only
        // feeds it this frame's facts.
        let hovering_track = output
            .track_id
            .and_then(|id| ui.ctx().read_response(id))
            .is_some_and(|response| response.hovered());
        self.input_flow
            .settle_focus(ui.ctx(), facts, hovering_track, output.track_id);
        if output.toggle_remaining {
            let next = !show_remaining;
            self.ui_state
                .set(ui_state::SHOW_REMAINING, UiValue::Bool(next));
        }
        // A scrub (drag or wheel) freezes the picture: pause once, remember
        // whether it was playing, and resume when the scrub commits.
        if (output.drag_started || output.wheel_started) && self.scrub_resume.is_none() {
            // A previous release may still be waiting to hand the screen back:
            // keep its resume intent.
            let pending_resume = self.seek_handoff.take().map(|handoff| handoff.resume);
            let playing =
                pending_resume.unwrap_or(self.player.state() == PlaybackState::Playing);
            self.scrub_resume = Some(playing);
            let _ = self.player.pause();
        }
        if let Some(origin) = output.cancel_restore {
            self.seek_queue.cancel();
            self.seek_handoff = None;
            self.overlay_thumbnail = None;
            let _ = self.player.seek_absolute(origin, false);
            if self.scrub_resume.take().unwrap_or(false) {
                let _ = self.player.play();
            }
        }
        // Hover and scrub are pure RAM lookups when storyboard is enabled.
        // When disabled, do no storyboard lookup/demand and no thumbnail overlay.
        if storyboard_enabled {
            if let Some(preview) = output.preview {
                // While a seek handoff covers the video, the overlay must keep the
                // image of the committed frame: replacing it with the hover image
                // would flash a different thumbnail just before playback resumes.
                if self.seek_handoff.is_none() {
                    self.overlay_thumbnail = self.storyboard.lookup(ui.ctx(), preview.time);
                }
            }
            if self.seek_bar.is_dragging() {
                // Contract: dragging shows the SAME image in tooltip and overlay.
                self.overlay_thumbnail = self.hover_thumbnail.clone();
            }
        } else {
            self.hover_thumbnail = None;
            if !self.seek_handoff.is_some() {
                self.overlay_thumbnail = None;
            }
            // Drag preview without storyboard: keyframe seek throttled.
            if let Some(target) = drag_preview_target(storyboard_enabled, self.seek_bar.is_dragging(), output.preview.map(|p| p.time)) {
                self.seek_queue.request(target);
            }
        }
        if let Some(target) = output.commit {
            self.seek_queue.cancel();
            // WYSIWYG: a scrub release goes exactly to the image the overlay
            // showed, never to a nearby cursor coordinate.
            let target = if output.drag_released || output.wheel_released {
                self.overlay_thumbnail
                    .as_ref()
                    .map(|hit| hit.time)
                    .unwrap_or(target)
            } else {
                target
            };
            self.seek_to_exact(target);
            if output.drag_released || output.wheel_released {
                let resume = self.scrub_resume.take().unwrap_or(false);
                // Keep the thumbnail overlay until mpv reports the seek done.
                self.seek_handoff = Some(SeekHandoff::new(now, resume));
            }
        }
        // Drop the overlay only when neither a scrub nor a seek handoff needs
        // it. This runs after the commit above: on the release frame the
        // handoff is already set, so the image shown during the drag stays up
        // until the new frame is ready instead of flashing the old one.
        if !self.seek_bar.is_scrubbing() && self.seek_handoff.is_none() {
            self.overlay_thumbnail = None;
        }
        let playing = self.player.state() == PlaybackState::Playing;
        // The resume offer shares the transport row (after Shuffle): its
        // appearance never changes the control panel height.
        let changes = crate::ui::transport_panel::transport_panel(
            &mut self.checkables,
            ui,
            playing,
            self.player.volume(),
            self.resume_offer,
        );
        if changes.start_over {
            self.start_over();
        }
        if let Some(volume) = changes.volume {
            let _ = self.player.set_volume(volume);
        }
        if changes.volume_committed {
            self.settings.set("volume", self.player.volume());
            let _ = self.settings.save();
        }
        if let Some(mute) = changes.mute {
            let _ = self.player.set_mute(mute);
            self.applied_mute = mute;
            self.settings.set("mute", mute);
            let _ = self.settings.save();
        }
    }


    /// Re-open the current media so a new storyboard setting takes effect
    /// now. The partial storyboard is checkpointed and resumed, so this does
    /// not throw away decoded slots.
    fn restart_storyboard(&mut self) {
        if !self.settings.get_bool("storyboard/enabled").unwrap_or(true) {
            self.storyboard.reset();
            return;
        }
        let Some(path) = self.current_media_path() else {
            return;
        };
        let duration = self.player.duration();
        if duration <= 0.0 {
            return;
        }
        let key = crate::file_id::key_for(Path::new(&path));
        let source_fps = crate::storyboard::generator::probe_source_fps(&path);
        self.storyboard.set_media(
            &path,
            &key,
            (duration * 1000.0).round() as u64,
            source_fps,
        );
    }

    fn apply_storyboard_enabled(&mut self, enabled: bool) {
        self.settings.set("storyboard/enabled", enabled);
        let _ = self.settings.save();
        if enabled {
            self.storyboard_pending = true;
            self.restart_storyboard();
        } else {
            self.storyboard.disable();
            self.storyboard_pending = false;
            self.hover_thumbnail = None;
            self.overlay_thumbnail = None;
        }
    }

    /// Once per media, when the duration is known: start storyboard generation.
    fn pump_storyboard(&mut self) {
        if !self.storyboard_pending {
            return;
        }
        // Start the storyboard once the new video actually plays: an ffprobe
        // spawn and a cache load must not compete with the switch.
        if self.pending_autoplay.is_some() {
            return;
        }
        let duration = self.player.duration();
        if duration <= 0.0 {
            return;
        }
        let Some(path) = self.current_media_path() else {
            return;
        };
        let key = crate::file_id::key_for(Path::new(&path));
        // One ffprobe at media load: the layout is never denser than the
        // source frame rate (denser slots would repeat the same frame).
        let source_fps = crate::storyboard::generator::probe_source_fps(&path);
        self.storyboard.set_media(
            &path,
            &key,
            (duration * 1000.0).round() as u64,
            source_fps,
        );
        self.storyboard_pending = false;
    }

    /// Seek bar thresholds: wheel step and drag throttle from settings, the
    /// rest from the spec defaults (single source: SeekBarConfig).
    fn seek_config(&self) -> seek_bar::SeekBarConfig {
        seek_bar::SeekBarConfig {
            wheel_step: self.settings.get_f64("playback/seekStep").unwrap_or(5.0),
            drag_throttle: Duration::from_millis(
                self.settings
                    .get_int("playback/seekThrottleMs")
                    .unwrap_or(0)
                    .max(0) as u64,
            ),
            ..seek_bar::SeekBarConfig::default()
        }
    }

    /// One pending seek at a time: while a seek runs, only the newest target
    /// is kept; intermediates are dropped (spec 4.3).
    fn pump_seek_queue(&mut self, now: Instant) {
        let throttle = if self.seek_bar.is_dragging() {
            self.seek_config().drag_throttle
        } else {
            Duration::ZERO
        };
        // Fresh engine position so a finished seek is detected immediately.
        if self.seek_bar.is_dragging() || self.seek_queue.target().is_some() {
            self.player.refresh_position();
        }
        if let Some((target, exact)) = self
            .seek_queue
            .poll(self.player.position(), now, throttle)
        {
            // Same end guard as the exact commits (seek to the end stays on
            // the last frame instead of closing the file).
            let target = seek_bar::clamp_seek_target(target, self.player.duration());
            if self.player.seek_absolute(target, !exact).is_err() {
                self.notify_error("Seek failed");
            }
        }
    }

    /// Exact seek with the spec's end guard; a failed command restores the
    /// engine position and reports concisely.
    fn seek_to_exact(&mut self, target: f64) {
        if self.player.idle_active() {
            // Playback ended (or stopped): nothing is loaded to seek. Reload
            // the current entry and apply the seek once it is ready.
            if let Some(index) = reload_target(
                true,
                self.playlist.current_index(),
                self.playlist.len(),
            ) {
                self.pending_seek_after_load = Some((index, target));
                self.play_playlist_index(index);
            }
            return;
        }
        let duration = self.player.duration();
        let target = seek_bar::clamp_seek_target(target, duration);
        let previous = self.player.position();
        if self.player.seek_absolute(target, false).is_err() {
            let _ = self.player.seek_absolute(previous, false);
            self.notify_error("Seek failed");
        }
    }

    /// Play/pause that also works after the video ended: with nothing loaded
    /// it reloads the current entry and plays it from the start.
    fn toggle_play_pause(&mut self) {
        if let Some(index) = reload_target(
            self.player.idle_active(),
            self.playlist.current_index(),
            self.playlist.len(),
        ) {
            self.play_playlist_index(index);
            return;
        }
        let _ = self.player.toggle_play_pause();
        // An explicit toggle wins over the held first frame.
        self.pending_autoplay = None;
    }

    /// Relative seek accumulated from the newest pending target, so quick
    /// repeated presses add up instead of restarting from the display.
    fn seek_by(&mut self, delta: f64) {
        let duration = self.player.duration();
        if !duration.is_finite() || duration <= 0.0 {
            return;
        }
        self.seek_queue
            .request_step(self.player.position(), delta, duration);
    }

    /// Position the next seek works from: the newest pending target, else the
    /// engine position.
    fn seek_base(&self) -> f64 {
        self.seek_queue
            .target()
            .unwrap_or_else(|| self.player.position())
    }

    /// Step one frame, pausing first (spec: frame step pauses).
    fn frame_step(&mut self, forward: bool) {
        let _ = self.player.pause();
        if self.player.frame_step(forward).is_err() {
            self.notify_error("Frame step failed");
        }
    }

    /// `L` cycles A, then B, then clears the A-B loop.
    fn cycle_ab(&mut self) {
        match seek_bar::ab_cycle_step(self.ab_loop) {
            seek_bar::AbCycleStep::SetA => {
                let a = self.seek_base();
                self.set_ab_a(a);
            }
            seek_bar::AbCycleStep::SetB => {
                let b = self.seek_base();
                self.set_ab_b(b);
            }
            seek_bar::AbCycleStep::Clear => {
                self.ab_loop = None;
                let _ = self.player.set_ab_loop(0.0, 0.0, true);
                self.notify_info("A-B loop cleared");
            }
        }
    }

    // ----- resume memory ------------------------------------------------------

    fn resume_enabled(&self) -> bool {
        self.settings
            .get_bool(resume::ENABLED_KEY)
            .unwrap_or(true)
    }

    /// Persist the current position when it is meaningful. Returns nothing;
    /// the config file is only rewritten when the stored value changed.
    fn save_resume_now(&mut self) {
        if !self.resume_enabled() {
            return;
        }
        let Some(path) = self.current_media_path() else {
            return;
        };
        let duration = self.player.duration();
        if duration <= 0.0 || self.player.idle_active() {
            return;
        }
        if resume::save(
            &mut self.settings,
            Path::new(&path),
            self.player.position(),
            duration,
        ) {
            let _ = self.settings.save();
        }
    }

    /// Every 5 s while a file is open (spec §3.4).
    fn persist_resume(&mut self, now: Instant) {
        if now.saturating_duration_since(self.last_resume_save)
            < Duration::from_secs(resume::SAVE_INTERVAL_SECONDS)
        {
            return;
        }
        self.last_resume_save = now;
        self.save_resume_now();
    }

    /// Once per loaded file: if a valid position was remembered, seek there
    /// and offer "Watch from start".
    fn check_resume(&mut self) {
        if !self.resume_check_pending {
            return;
        }
        let duration = self.player.duration();
        if duration <= 0.0 || self.player.idle_active() {
            return;
        }
        self.resume_check_pending = false;
        // An explicit seek after the end wins over the resume offer. It goes
        // through the queue so the thumb shows the target immediately instead
        // of falling back to 0 while the reloaded file seeks.
        if let Some((index, target)) = self.pending_seek_after_load.take() {
            if self.playlist.current_index() == Some(index) {
                self.seek_queue.request_exact(target);
            }
            return;
        }
        if !self.resume_enabled() {
            return;
        }
        let Some(path) = self.current_media_path() else {
            return;
        };
        if let Some(position) = resume::load(&self.settings, Path::new(&path), duration) {
            self.resume_offer = Some(position);
            // Same reason: show the resume target on the thumb right away.
            self.seek_queue.request_exact(position);
        }
    }

    /// Drop the offer, forget the saved position and go back to 0.
    fn start_over(&mut self) {
        self.resume_offer = None;
        if let Some(path) = self.current_media_path() {
            if resume::clear(&mut self.settings, Path::new(&path)) {
                let _ = self.settings.save();
            }
        }
        self.seek_to_exact(0.0);
    }

    // ----- subtitles ----------------------------------------------------------

    fn current_media_path(&self) -> Option<String> {
        self.playlist.current_item().map(|item| item.path.clone())
    }

    fn current_video_stem(&self) -> String {
        self.current_media_path()
            .as_deref()
            .and_then(|path| Path::new(path).file_stem())
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// A new video is ready in mpv: restore its per-video state and resolve
    /// the default subtitle track (spec §3.2).
    fn on_video_loaded(&mut self) {
        self.subtitle_video_key = self
            .current_media_path()
            .as_deref()
            .and_then(|path| subtitle::VideoKey::for_path(Path::new(path)))
            .map(|key| key.id());
        self.subtitle_state = self
            .subtitle_video_key
            .as_deref()
            .map(|key| subtitle::load_video_state(&self.settings, key))
            .unwrap_or_default();
        let _ = self
            .player
            .set_subtitle_delay(self.subtitle_state.delay_ms as f64 / 1000.0);
        if self.subtitle_state.encoding == "auto" {
            let _ = self.player.set_subtitle_codepage("auto");
        } else {
            let _ = self.player.set_subtitle_codepage(&self.subtitle_state.encoding);
            let _ = self.player.reload_subtitles();
        }
        self.subtitle_tracks = self.player.subtitle_tracks();
        self.apply_current_subtitle_selection();
        // Chapters and the resume offer belong to the new file.
        self.chapters = self.player.chapters().to_vec();
        self.resume_offer = None;
        self.resume_check_pending = true;
        self.last_resume_save = Instant::now();
        self.scrub_resume = None;
        self.hover_thumbnail = None;
        self.overlay_thumbnail = None;
        self.seek_handoff = None;
        // New media: drop the old storyboard and start generating once the
        // duration is known. Replaying the same file (EOF -> play, seek to
        // start, repeat one) reloads it through mpv but must NOT decode every
        // thumbnail again: the RAM storyboard for that file is still valid.
        if !storyboard_reusable(
            self.storyboard.media_key(),
            self.current_media_path().as_deref(),
        ) {
            self.storyboard.reset();
            self.storyboard_pending = self.settings.get_bool("storyboard/enabled").unwrap_or(true);
        }
    }

    /// Apply the selection rules to the current track list.
    fn apply_current_subtitle_selection(&mut self) {
        let preferred = self.subtitle_prefs.preferred_languages();
        let audio = self.player.audio_language();
        let video_stem = self.current_video_stem();
        let selected = {
            let input = SelectionInput {
                tracks: &self.subtitle_tracks,
                preferred: &preferred,
                audio_language: audio.as_deref(),
                saved: &self.subtitle_state,
                sdh: self.subtitle_prefs.sdh,
                video_stem: &video_stem,
            };
            subtitle::select_track(&input).map(|track| track.id)
        };
        let _ = self.player.set_subtitle_track(selected);
        let _ = self.player.set_subtitle_visibility(selected.is_some());
        self.checkables.subtitle_visible = selected.is_some();
        self.applied_subtitle_visible = selected.is_some();
        self.refresh_subtitle_ui();
    }

    fn refresh_subtitle_ui(&mut self) {
        self.checkables.subtitle_tracks = self
            .subtitle_tracks
            .iter()
            .map(|track| (track.id, track.label()))
            .collect();
        let visible = self.player.subtitle_visible();
        self.checkables.subtitle_sid = if visible {
            self.player.subtitle_id()
        } else {
            None
        };
        self.checkables.subtitle_delay_ms = (self.player.subtitle_delay() * 1000.0).round() as i64;
        self.checkables.subtitle_encoding = self.subtitle_state.encoding.clone();
        self.checkables.subtitle_visible = visible;
    }

    fn persist_subtitle_state(&mut self) {
        let Some(key) = self.subtitle_video_key.clone() else {
            return;
        };
        subtitle::save_video_state(&mut self.settings, &key, &self.subtitle_state);
        let _ = self.settings.save();
    }

    /// User picked a track (or off): remember it for this video.
    fn select_subtitle_track(&mut self, sid: Option<i64>) {
        let _ = self.player.set_subtitle_track(sid);
        let visible = sid.is_some();
        let _ = self.player.set_subtitle_visibility(visible);
        self.checkables.subtitle_visible = visible;
        self.applied_subtitle_visible = visible;
        match sid {
            Some(sid) => {
                let key = self
                    .subtitle_tracks
                    .iter()
                    .find(|track| track.id == sid)
                    .map(SubtitleTrack::key)
                    .unwrap_or_else(|| format!("embedded:{sid}"));
                self.subtitle_state.choice = SavedChoice::Track;
                self.subtitle_state.track_key = key;
            }
            None => {
                self.subtitle_state.choice = SavedChoice::Off;
                self.subtitle_state.track_key.clear();
            }
        }
        self.persist_subtitle_state();
        self.subtitle_refresh = true;
    }

    fn adjust_subtitle_delay(&mut self, delta_ms: i64) {
        let current = (self.player.subtitle_delay() * 1000.0).round() as i64;
        let next = current + delta_ms;
        let _ = self.player.set_subtitle_delay(next as f64 / 1000.0);
        self.subtitle_state.delay_ms = next;
        self.persist_subtitle_state();
        self.subtitle_refresh = true;
    }

    fn change_subtitle_font_size(&mut self, delta: f32) {
        self.subtitle_prefs.font_size_percent =
            (self.subtitle_prefs.font_size_percent + delta).clamp(2.0, 12.0);
        self.subtitle_prefs.save(&mut self.settings);
        let _ = self.settings.save();
        let _ = self.player.apply_subtitle_prefs(&self.subtitle_prefs);
    }

    fn set_subtitle_encoding(&mut self, encoding: &str) {
        self.subtitle_state.encoding = encoding.to_string();
        let _ = self.player.set_subtitle_codepage(encoding);
        let _ = self.player.reload_subtitles();
        self.persist_subtitle_state();
        self.subtitle_tracks = self.player.subtitle_tracks();
        self.apply_current_subtitle_selection();
    }

    /// Load a subtitle file picked by the user or dropped on the window.
    fn add_external_subtitle(&mut self, path: &Path) {
        if let Ok(metadata) = std::fs::metadata(path) {
            if metadata.len() > subtitle::MAX_TEXT_SUBTITLE_BYTES {
                self.notify_error("Subtitle file is too large (limit 20 MB)");
                return;
            }
        }
        let encoding = if self.subtitle_state.encoding == "auto" {
            subtitle::detect_encoding(path, &self.subtitle_prefs.fallback_encoding)
        } else {
            self.subtitle_state.encoding.clone()
        };
        let _ = self.player.set_subtitle_codepage(&encoding);
        let text = path.to_string_lossy().into_owned();
        let language = subtitle::language_from_filename(path);
        let title = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        match self
            .player
            .add_subtitle_file(&text, title.as_deref(), language.as_deref())
        {
            Ok(()) => {
                let _ = self.player.set_subtitle_visibility(true);
                self.subtitle_tracks = self.player.subtitle_tracks();
                if let Some(track) = self
                    .subtitle_tracks
                    .iter()
                    .find(|track| track.path.as_deref() == Some(path))
                {
                    self.subtitle_state.choice = SavedChoice::Track;
                    self.subtitle_state.track_key = track.key();
                }
                self.subtitle_state.encoding = encoding;
                self.checkables.subtitle_visible = true;
                self.applied_subtitle_visible = true;
                self.persist_subtitle_state();
                self.subtitle_refresh = true;
            }
            Err(status) => self.notify_error(status.message()),
        }
    }

    /// Dispatch the media actions bound in the shortcut table. Resolution and
    /// key consumption are owned by input_flow; only the effect stays here.
    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        // A dialog or an open menu owns the keys (menu navigation).
        let blocked = self.dialogs.any_open()
            || self.dialog_purpose.is_some()
            || self.context_menu.is_some()
            || egui::Popup::is_any_open(ctx);
        let probe = std::env::var_os("PV_SHORTCUT_PROBE").is_some();
        if probe && (blocked || ctx.text_edit_focused()) {
            eprintln!(
                "KEYS pass={} blocked={blocked} dialogs={} purpose={} menu={} popup={} text_focus={} focused={:?}",
                ctx.cumulative_pass_nr(),
                self.dialogs.any_open(),
                self.dialog_purpose.is_some(),
                self.context_menu.is_some(),
                egui::Popup::is_any_open(ctx),
                ctx.text_edit_focused(),
                ctx.memory(|memory| memory.focused()),
            );
        }
        if let Some(id) = crate::keymap::take_shortcut(ctx, &self.settings, blocked) {
            if probe {
                eprintln!("KEYS pass={} fired={id}", ctx.cumulative_pass_nr());
            }
            // A toggle-enabled shortcut flips a checkable action instead of
            // setting it (Ctrl+Shift+M toggles minimal mode).
            let value = crate::keymap::dispatch_value(&self.settings, &self.checkables, &id);
            crate::actions::dispatch(&id, &mut self.checkables, value);
        }
    }

    // ----- gestures -----------------------------------------------------------

    fn apply_gesture(&mut self, gesture: Gesture, ui: &mut egui::Ui) {
        match gesture {
            Gesture::TogglePlayPause => {
                let _ = self.player.toggle_play_pause();
                // An explicit toggle wins over the held first frame.
                self.pending_autoplay = None;
            }
            Gesture::ToggleFullscreen => {
                let current = self.checkables.get("video.fullscreen").unwrap_or(false);
                self.checkables.set("video.fullscreen", !current);
            }
            Gesture::ZoomStep(step) => {
                // 1.0 = fit; each step multiplies by ZOOM_STEP.
                let next = self.zoom * ZOOM_STEP.powf(f64::from(step));
                self.set_zoom(next);
            }
            Gesture::Pan(dx, dy) => {
                let _ = self.player.set_video_pan((dx / 100.0) as f64, (-dy / 100.0) as f64);
            }
            Gesture::ContextMenu => {
                // Context menu actions are wired in Phase 6 (dialogs).
            }
        }
        let _ = ui;
    }
}

impl eframe::App for VidCraftApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let now = Instant::now();
        // One normalization point per frame: window moves, focus and shortcut
        // policy all live in input_flow.
        let interaction_owned_elsewhere = self.dialogs.any_open()
            || self.dialog_purpose.is_some()
            || self.context_menu.is_some();
        let facts = self.input_flow.begin_frame(
            ui.ctx(),
            self.control_panel_state.last_panel_rect(),
            interaction_owned_elsewhere,
        );
        if let Some(perf) = &mut self.perf {
            perf.begin_frame(ui.ctx().cumulative_pass_nr());
        }
        // Fullscreen: hide the pointer after 3 s of stillness, restore it on
        // the next move. Scheduled repaint makes the hide fire with no input.
        let pointer = ui.ctx().input(|input| input.pointer.hover_pos());
        let (cursor_change, cursor_repaint) =
            self.cursor_autohide
                .update(now, pointer, self.checkables.fullscreen);
        if let Some(visible) = cursor_change {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CursorVisible(visible));
        }
        if let Some(after) = cursor_repaint {
            ui.ctx().request_repaint_after(after);
        }
        // mpv events update position/duration/pause/end state; drain them
        // before anything reads the player.
        let events_start = Instant::now();
        let player_started = Instant::now();
        if self.player.process_events() {
            ui.ctx().request_repaint();
        }
        let player_us = player_started.elapsed().as_micros();
        // Thumbnail decoder results arrive asynchronously.
        // Storyboard frames arrive from ffmpeg; upload a bounded number.
        let poll_started = Instant::now();
        self.storyboard.poll();
        self.preview_storyboard.poll();
        // Keep the playing media the newest LRU entry: previews of other
        // files must never evict it as "oldest last used".
        if now.saturating_duration_since(self.last_storyboard_touch)
            >= std::time::Duration::from_secs(60)
        {
            self.last_storyboard_touch = now;
            self.storyboard.mark_cache_used();
        }
        let poll_us = poll_started.elapsed().as_micros();
        let mut events_time = events_start.elapsed();
        if std::env::var_os("PV_PLAYLIST_PROBE").is_some() {
            eprintln!(
                "APP pass={} player_us={} poll_us={} events_us={}",
                ui.ctx().cumulative_pass_nr(),
                player_us,
                poll_us,
                events_time.as_micros(),
            );
        }
        // Release the held first frame of a media switch: start as soon as a
        // frame is ready, or after the deadline so a broken file cannot
        // leave playback paused forever.
        if let Some(deadline) = self.pending_autoplay {
            let frame_ready = self
                .renderer
                .as_ref()
                .is_some_and(|renderer| renderer.take_update());
            if frame_ready {
                ui.ctx().request_repaint();
            }
            if autoplay_ready(frame_ready, now, deadline) {
                self.pending_autoplay = None;
                let _ = self.player.play();
            }
        }
        // Center play indicator: only a deliberate pause, never a media
        // transition or the end of a file.
        self.pause_indicator.update(
            now,
            !shows_pause_indicator(
                self.pending_autoplay.is_some(),
                self.player.idle_active(),
                self.player.state() == PlaybackState::Paused,
            ),
        );
        if self.pause_indicator.is_animating() {
            ui.ctx().request_repaint();
        }
        // A new file was loaded: apply its saved subtitle choice, delay and
        // encoding, then resolve the default track.
        let generation = self.player.file_generation();
        if generation != self.subtitle_generation {
            self.subtitle_generation = generation;
            self.on_video_loaded();
        }
        if self.subtitle_refresh {
            self.subtitle_refresh = false;
            self.refresh_subtitle_ui();
        }
        self.check_resume();
        self.pump_storyboard();
        self.handle_shortcuts(ui.ctx());
        // Repaints are driven by mpv events and render updates (they call
        // request_repaint from their threads); autohide schedules its own
        // deadline. Notifications are kept in the model but never displayed.
        self.sync_ui_state();
        self.notifications.expire(now);
        self.notifications
            .set_hidden(self.checkables.minimal_mode || self.checkables.fullscreen);

        if let Some(renderer) = &self.renderer {
            if renderer.take_update() {
                ui.ctx().request_repaint();
            }
        }

        // Resolve and apply the PhotoCraft-style appearance every time the
        // saved mode/slots (or the OS appearance in Auto) change.
        let system_light = ui.ctx().system_theme().map(|t| t == egui::Theme::Light);
        let mode = AppearanceMode::parse(self.settings.get("interface/appearanceMode").unwrap_or("dark"))
            .unwrap_or(AppearanceMode::Dark);
        let light = ThemeId::parse_in(self.settings.get("interface/lightTheme").unwrap_or("craft.pro"), false)
            .unwrap_or(ThemeId::ProLight);
        let dark = ThemeId::parse_in(self.settings.get("interface/darkTheme").unwrap_or("craft.artcraft"), true)
            .unwrap_or(ThemeId::ProMedium);
        let (theme_id, is_dark) = theme::resolve(mode, system_light, light, dark);
        if self.applied_theme != Some((theme_id, is_dark)) {
            self.tokens = theme::tokens_for(theme_id);
            theme::apply(ui.ctx(), self.tokens);
            self.applied_theme = Some((theme_id, is_dark));
        }

        let panels_start = Instant::now();
        // Self-drawn window chrome (borderless window, custom title bar).
        // Fullscreen shows only the video, the control panel and the
        // right-click menu, so the title bar is skipped entirely.
        if !self.checkables.fullscreen {
            crate::ui::title_bar::title_bar(
                ui,
                frame,
                &mut self.checkables,
                &mut self.title_bar_state,
                &mut self.settings,
                crate::ui::title_bar::TitleBarStyle {
                    tokens: &self.tokens,
                    show_menus: self.ui_state.effective_visible(ui_state::MENU_BAR_VISIBLE),
                },
            );
        }

        if self.ui_state.effective_visible(ui_state::TOOLBARS_VISIBLE) {
            egui::Panel::top("toolbar").show(ui, |ui| {
                crate::ui::toolbar::toolbars_ui(
                    &mut self.checkables,
                    ui,
                    self.player.state() == PlaybackState::Playing,
                    &self.settings,
                );
            });
        }

        // Control panel placement: stacked reserves space in the layout;
        // overlay floats above the video and is drawn after the central panel.
        let minimal = self.checkables.minimal_mode;
        let mode = control_panel::resolve_mode(
            self.ui_state.text(ui_state::CONTROL_PANEL_PLACEMENT),
            self.checkables.fullscreen,
        );
        // Fullscreen transiently forces autohide; the stored preference is
        // never written and applies again on exit.
        let autohide = control_panel::effective_autohide(
            self.settings.get_bool("controls/autohide").unwrap_or(true),
            self.checkables.fullscreen,
        );
        let hide_timeout = Duration::from_millis(
            self.settings
                .get_int("controls/hideTimeoutMs")
                .unwrap_or(5000)
                .max(0) as u64,
        );
        let pointer = ui.ctx().input(|input| input.pointer.hover_pos());
        let panel_rect = self.control_panel_state.last_panel_rect();
        let interaction_blocked = facts.pointer_down
            || self.seek_bar.is_scrubbing()
            || input_flow::panel_has_focus(ui.ctx(), panel_rect)
            || self.context_menu.is_some()
            || self.dialog_purpose.is_some()
            || self.dialogs.any_open();
        let decision = self.control_panel_state.update(control_panel::AutohideInput {
            now,
            pointer,
            panel_rect,
            autohide: autohide && !minimal,
            timeout: hide_timeout,
            playing: self.player.state() == PlaybackState::Playing,
            interaction_blocked,
            window_rect: ui.ctx().content_rect(),
        });
        if let Some(after) = decision.request_repaint_after {
            ui.ctx().request_repaint_after(after);
        }

        // The playlist dock is laid out BEFORE the control panel in both
        // placements, so it always spans the full height below the title bar
        // and the control panel is pushed to its left (stacked) instead of
        // sitting under it.
        // Playlist dock on the right (View > Playlist, Playlist > Show Playlist).
        // The layout plan owns the horizontal space contract: it clamps the
        // dock against the video floor (so the separator stops instead of
        // squeezing its neighbours) and degrades the dock - strip, then
        // hidden - when the window itself is too small. It runs every frame,
        // so a window resize is handled exactly like a separator drag.
        let frame_margin = egui::Frame::side_top_panel(ui.style()).total_margin().sum().x;
        let layout_input = crate::ui::layout::LayoutInput {
            region: ui.available_rect_before_wrap(),
            playlist: crate::ui::layout::PlaylistInput {
                visible: self.ui_state.effective_visible(ui_state::PLAYLIST_VISIBLE),
                collapsed: self.playlist_panel.collapsed,
                // The row width is content width; the panel's frame adds its
                // margins outside it (egui's side panel frame).
                min_width: self.playlist_panel.min_width + frame_margin,
                requested_width: self.playlist_width,
            },
            video_min: crate::ui::layout::VIDEO_MIN_SIZE,
        };
        let plan = crate::ui::layout::plan(layout_input);
        debug_assert!(plan.is_consistent(&layout_input));
        if std::env::var_os("PV_LAYOUT_PROBE").is_some() {
            eprintln!(
                "LAYOUT region={:?} playlist_min={} requested={} -> {:?} range={:?} taken={} content={:?} degraded={}",
                layout_input.region,
                layout_input.playlist.min_width,
                layout_input.playlist.requested_width,
                plan.playlist,
                plan.playlist_width,
                plan.playlist_taken,
                plan.content,
                plan.degraded,
            );
        }
        // A collapsed playlist reserves nothing: the video owns the whole
        // content column and only the floating toggle is drawn later.
        if plan.playlist == crate::ui::layout::PlaylistState::Expanded {
            // After a temporary clamp (small window), the preferred width
            // comes back as soon as it fits again.
            if plan.playlist_width.max >= self.playlist_width
                && !ui.input(|input| input.pointer.any_down())
            {
                crate::ui::layout::restore_preferred_width(
                    ui.ctx(),
                    "playlist",
                    self.playlist_width,
                );
            }
            let panel = egui::Panel::right("playlist")
                // Restored from the config, never below the action row.
                .default_size(plan.playlist_width.clamp(self.playlist_width))
                // Never narrower than the action button row: it must stay on
                // one line (measured by the panel itself).
                .min_size(plan.playlist_width.min)
                // Never wider than the video floor allows.
                .max_size(plan.playlist_width.max)
                .resizable(true);
            self.playlist_panel.hover_image = self.hover_preview_image.take();
            let shown = panel.show(ui, |ui| {
                    let requests = playlist_panel::playlist_panel(
                        ui,
                        &mut self.playlist,
                        &mut self.playlist_order,
                        &mut self.playlist_panel,
                        self.settings
                            .get_f64("controls/overlayOpacity")
                            .unwrap_or(0.85) as f32,
                    );
                    for request in requests {
                        match request {
                            PlaylistRequest::Play(index) => self.play_playlist_index(index),
                            PlaylistRequest::AddFiles => {
                                self.open_dialog(DialogPurpose::AddFiles, ui.ctx());
                            }
                            PlaylistRequest::Save => {
                                self.open_dialog(DialogPurpose::SavePlaylist, ui.ctx());
                            }
                            PlaylistRequest::Load => {
                                self.open_dialog(DialogPurpose::LoadPlaylist, ui.ctx());
                            }
                            PlaylistRequest::Hide => self.checkables.playlist = false,
                            PlaylistRequest::Persist => {
                                self.checkables.repeat = self.playlist_order.repeat_mode();
                                self.checkables.shuffle = self.playlist_order.shuffle();
                                self.persist_order_settings();
                            }
                        }
                    }
                });
            // Remember the width only when the USER dragged the separator:
            // a width change caused by the plan clamping the dock in a small
            // window must not overwrite the saved preference.
            let resizing = ui
                .ctx()
                .read_response(crate::ui::layout::panel_resize_id("playlist"))
                .is_some_and(|response| response.dragged() || response.drag_stopped());
            if resizing {
                let width = shown.response.rect.width().min(plan.playlist_width.max);
                if (width - self.playlist_width).abs() > 0.5 {
                    self.playlist_width = width;
                    self.playlist_width_changed_at = Some(now);
                }
            }
        }
        // Playlist hover preview: one keyframe slideshow at a time, driven
        // from the item under the pointer (the panel reports it every shown
        // frame). Leaving the item, dragging or hovering its remove button
        // stops it and releases its RAM.
        let hovered = if plan.playlist == crate::ui::layout::PlaylistState::Expanded {
            self.playlist_panel.hovered.clone()
        } else {
            None
        };
        let storyboard_enabled = self.settings.get_bool("storyboard/enabled").unwrap_or(true);
        self.hover_preview_image = self.hover_preview.update(
            ui.ctx(),
            now,
            hovered.as_ref(),
            storyboard_enabled,
            &mut self.storyboard,
            &mut self.preview_storyboard,
        );

        // The panel background for this frame: opaque when stacked, the
        // configured alpha when overlaying. Shared with the center indicator.
        let panel_opacity = self
            .settings
            .get_f64("controls/overlayOpacity")
            .unwrap_or(0.85) as f32;
        let panel_background = control_panel::panel_background(
            self.tokens.chrome,
            mode,
            if mode == PlacementMode::Overlay {
                panel_opacity
            } else {
                1.0
            },
        );
        let mut control_rect = egui::Rect::NOTHING;
        if !minimal && mode == PlacementMode::Stacked && !decision.hidden {
            let advanced_visible = self
                .settings
                .get_bool("controls/advancedVisible")
                .unwrap_or(false);
            let background = panel_background;
            // No panel frame or separator: the panel must be exactly the
            // content frame the overlay also draws, so switching placements
            // moves nothing inside.
            let panel = egui::Panel::bottom("control-panel")
                .frame(egui::Frame::NONE)
                .show_separator_line(false)
                .show(ui, |ui| {
                    control_panel::control_panel_ui(ui, background, advanced_visible, |ui| {
                        self.control_panel_contents(ui, now, facts);
                    });
                });
            // The panel's response rect is its outer content rect, which can
            // reach past the space the dock gave it; hit tests and autohide
            // must only ever see the visible part.
            control_rect = panel.response.rect.intersect(plan.content);
            self.control_panel_state.set_panel_rect(control_rect);
        }

        let mut panels_time = panels_start.elapsed();

        // No frame padding: the video surface sits flush against the edges.
        let mut video_input = None;
        // While scrubbing (and until the exact frame is ready) the thumbnail
        // takes the video's place, covering exactly the same rect.
        let overlay_texture = if self.seek_bar.is_scrubbing() || self.seek_handoff.is_some() {
            self.overlay_thumbnail
                .as_ref()
                .map(|hit| hit.texture.clone())
                .or_else(|| self.hover_thumbnail.as_ref().map(|hit| hit.texture.clone()))
        } else {
            None
        };
        let central = egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(self.tokens.canvas))
            .show(ui, |ui| {
                match &overlay_texture {
                    Some(texture) => {
                        // mpv's own integer picture rect, so the overlay sits
                        // exactly on the video frame; a float fit can be 1 px
                        // off and the switch flashes. Falls back while mpv's
                        // numbers lag a resize.
                        let picture = self.player.video_picture().and_then(|picture| {
                            crate::ui::video_surface::picture_rect(
                                ui.max_rect(),
                                picture,
                                ui.pixels_per_point(),
                            )
                        });
                        crate::ui::video_surface::paint_thumbnail(ui, texture, picture)
                    }
                    None => {
                        // While the user drags a panel edge, mpv keeps its
                        // render size and the frame is scaled instead: mpv
                        // reconfigures its output on every size change, which
                        // was the remaining 64-140 ms stall.
                        let video_width = ui.max_rect().width();
                        let pointer_down = ui.input(|input| input.pointer.any_down());
                        let resizing =
                            is_resizing(pointer_down, self.last_video_width, video_width);
                        self.last_video_width = Some(video_width);
                        let resize = resizing.then(|| crate::player::renderer::Resize {
                            margins: self.player.video_picture().map(|picture| {
                                (
                                    picture.margin_top as i32,
                                    picture.margin_bottom as i32,
                                    picture.margin_left as i32,
                                    picture.margin_right as i32,
                                )
                            }),
                        });
                        crate::ui::video_surface::paint_video(
                            ui,
                            self.renderer.as_ref().map(|r| r.handle()),
                            self.perf.as_ref().map(|perf| perf.video_timer()),
                            resize,
                        )
                    }
                }
                // Center play indicator (animated) over the video picture.
                let picture = self
                    .player
                    .video_picture()
                    .and_then(|picture| {
                        crate::ui::video_surface::picture_rect(
                            ui.max_rect(),
                            picture,
                            ui.pixels_per_point(),
                        )
                    })
                    .unwrap_or_else(|| ui.max_rect());
                crate::ui::video_surface::paint_pause_indicator(
                    ui,
                    picture,
                    &self.pause_indicator,
                    panel_background,
                );
                // Capture input now; the gesture filter needs the final
                // control-panel rect, known only after every panel is drawn.
                let response = ui.interact(
                    ui.max_rect(),
                    ui.id().with("video-gestures"),
                    egui::Sense::click_and_drag(),
                );
                video_input = Some(VideoInput {
                    rect: ui.max_rect(),
                    events: ui.input(|input| input.events.clone()),
                    ctrl: ui.input(|input| input.modifiers.ctrl),
                    pointer: ui.input(|input| input.pointer.hover_pos()),
                    layer: ui.layer_id(),
                    response,
                });
            });
        self.last_video_rect = Some(central.response.rect);

        // Collapsed playlist: a floating toggle over the video's top-right
        // corner. It reserves no layout space (the video owns the whole
        // content column) and sits above the video like the overlay control
        // panel at the bottom. The icon is flipped from the expanded header's
        // collapse chevron.
        if plan.playlist == crate::ui::layout::PlaylistState::Collapsed {
            let video_rect = central.response.rect;
            let opacity = self
                .settings
                .get_f64("controls/overlayOpacity")
                .unwrap_or(0.85) as f32;
            let background = control_panel::panel_background(
                self.tokens.chrome,
                PlacementMode::Overlay,
                opacity,
            );
            let size = 26.0;
            let margin = crate::ui::layout::COLLAPSE_BUTTON_MARGIN;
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
                        self.playlist_panel.collapsed = false;
                    }
                });
        }

        // Overlay control panel: an Area above the video, anchored to the
        // bottom of the video area (above the status bar when visible). Middle
        // order keeps it below menus and dialog windows, which are drawn later.
        if !minimal && mode == PlacementMode::Overlay && !decision.hidden {
            let overlay_start = Instant::now();
            let video_rect = central.response.rect;
            let window_rect = ui.ctx().content_rect();
            let offset = egui::vec2(video_rect.min.x, -(window_rect.max.y - video_rect.max.y));
            let advanced_visible = self
                .settings
                .get_bool("controls/advancedVisible")
                .unwrap_or(false);
            let background = panel_background;
            let area = egui::Area::new(egui::Id::new("control-panel-overlay"))
                .order(egui::Order::Middle)
                .anchor(egui::Align2::LEFT_BOTTOM, offset)
                .show(ui.ctx(), |ui| {
                    ui.set_width(video_rect.width());
                    control_panel::control_panel_ui(ui, background, advanced_visible, |ui| {
                        self.control_panel_contents(ui, now, facts);
                    });
                });
            // The Area is anchored to the video and must stay inside it: the
            // transport row wraps instead of overflowing (layout contract).
            // +4: a wrapped row reports one item spacing past the last widget
            // it could not place (egui measurement, nothing is painted there).
            debug_assert!(
                area.response.rect.max.x <= video_rect.max.x + 4.0,
                "control panel {:?} escaped the video {:?}",
                area.response.rect,
                video_rect
            );
            control_rect = area.response.rect.intersect(video_rect);
            self.control_panel_state.set_panel_rect(control_rect);
            panels_time += overlay_start.elapsed();
        }

        // Keep subtitles above the control panel while it is visible. mpv's
        // margin is in 720p-scaled units: scale = video_height / 720.
        let video_height = central.response.rect.height().max(1.0);
        let panel_height = if control_rect == egui::Rect::NOTHING {
            0.0
        } else {
            control_rect.height()
        };
        let margin_offset = subtitle::margin_offset_for_panel(panel_height, video_height);
        if margin_offset != self.subtitle_margin_offset {
            self.subtitle_margin_offset = margin_offset;
            let _ = self.player.set_subtitle_margin_offset(margin_offset);
        }

        // Feed pointer events from egui into the gesture recognizer, after all
        // panels exist: clicks on the control panel must never toggle playback.
        if let Some(input) = video_input {
            let VideoInput {
                rect,
                events,
                ctrl,
                pointer,
                layer,
                response,
            } = input;
            let ctx = ui.ctx().clone();
            let mut gestures = Vec::new();
            for event in events {
                // Only where the video is the topmost layer and no control
                // panel covers the pointer.
                let top_layer_at = |pos: egui::Pos2| ctx.layer_id_at(pos) == Some(layer);
                if !crate::ui::video_surface::event_hits_video(
                    rect,
                    &event,
                    pointer,
                    &top_layer_at,
                    control_rect,
                ) {
                    continue;
                }
                match event {
                    egui::Event::PointerButton { pos, button, pressed, .. } => {
                        let kind = if button == egui::PointerButton::Primary {
                            MouseButton::Left
                        } else {
                            MouseButton::Right
                        };
                        if pressed {
                            if let Some(g) = self.gesture.press(kind, pos) {
                                gestures.push(g);
                            }
                        } else if let Some(g) = self.gesture.release(pos, now) {
                            gestures.push(g);
                        }
                    }
                    egui::Event::PointerMoved(pos) => {
                        if let Some(g) = self.gesture.pointer_move(pos) {
                            gestures.push(g);
                        }
                    }
                    egui::Event::MouseWheel { delta, .. } => {
                        if let Some(g) = self.gesture.wheel(delta.y, ctrl) {
                            gestures.push(g);
                        }
                    }
                    _ => {}
                }
            }
            let pointer_over_panel = pointer.is_some_and(|pos| control_rect.contains(pos));
            if !pointer_over_panel && response.double_clicked() {
                if let Some(g) = self.gesture.double_click() {
                    gestures.push(g);
                }
            }
            for gesture in gestures {
                self.apply_gesture(gesture, ui);
            }
        }

        if !self.checkables.fullscreen {
            crate::ui::title_bar::resize_handles(ui);
        }

        // Right-click menus on the video surface and the control panel.
        let just_opened = context_menu::detect(
            ui,
            central.response.rect,
            control_rect,
            &mut self.context_menu,
        );
        if let Some(command) = context_menu::show(
            ui.ctx(),
            &mut self.context_menu,
            &mut self.checkables,
            &mut self.settings,
            &mut self.ui_state,
            just_opened,
        ) {
            self.checkables.push_command(command);
        }

        // Preferences and Keyboard Shortcuts windows. Fullscreen shows only
        // the video, control panel and right-click menu; dialogs requested in
        // fullscreen leave it first (see leave_fullscreen_for_dialog), and any
        // dialog already open is hidden until fullscreen ends.
        if !self.checkables.fullscreen {
            let outcome = dialogs::show(ui.ctx(), &mut self.dialogs, &mut self.settings);
            if outcome.preferences_applied {
                let speed = self.settings.get_f64("playback/defaultSpeed").unwrap_or(1.0);
                let _ = self.player.set_speed(speed);
                if outcome.resume_history_cleared {
                    self.resume_offer = None;
                }
                self.subtitle_prefs = SubtitlePrefs::load(&self.settings);
                let _ = self.player.apply_subtitle_prefs(&self.subtitle_prefs);
                if self.subtitle_state.choice == SavedChoice::None {
                    self.apply_current_subtitle_selection();
                }
                self.notify_info("Preferences applied");
            }
            if let Some(enabled) = outcome.storyboard_enabled {
                self.apply_storyboard_enabled(enabled);
            }
            if let Some(threads) = outcome.storyboard_threads {
                // Apply now: reload the active storyboard with the new thread
                // count (the cached keyframe grid is resumed, not rescanned).
                self.storyboard.set_threads(threads);
                if self.settings.get_bool("storyboard/enabled").unwrap_or(true) {
                    self.restart_storyboard();
                }
            }
            if let Some(url) = outcome.open_url {
                self.open_paths(vec![PathBuf::from(url)], true);
            }
        }

        // Remember the window geometry for the next launch (saved on exit).
        self.window_maximized = ui.input(|input| input.viewport().maximized.unwrap_or(false));
        if let Some(rect) = ui.input(|input| input.viewport().outer_rect) {
            if !self.window_maximized {
                self.last_window_rect = Some(rect);
            }
        }

        // Deferred work: dialogs, background jobs, queued commands and the
        // playlist sequencer run once per frame after every UI surface.
        if !self.checkables.fullscreen {
            self.pump_file_dialog(ui.ctx());
        }
        let jobs_start = Instant::now();
        self.pump_jobs();
        events_time += jobs_start.elapsed();
        self.run_commands(ui.ctx());
        self.pump_seek_queue(now);
        // Hand the screen back to the video once mpv reports the seek done.
        if let Some(handoff) = self.seek_handoff {
            self.player.refresh_position();
            if handoff.ready(now, self.player.is_seeking()) {
                self.seek_handoff = None;
                self.overlay_thumbnail = None;
                // hover_thumbnail is deliberately kept: the tooltip is drawn
                // before the hover update next frame, so clearing it here
                // blinks the thumbnail off for one frame when playback starts.
                if handoff.resume {
                    let _ = self.player.play();
                }
            }
        }
        self.sync_checkable_effects(ui.ctx());
        self.handle_end_of_file();
        self.handle_dropped_files(ui.ctx());
        self.handle_startup_path();
        self.poll_forwarded_paths(ui.ctx());
        self.persist_resume(now);
        self.persist_ui_state(now);
        let playlist_rows = self.playlist.len();
        if let Some(perf) = &mut self.perf {
            perf.end_frame(events_time, panels_time, playlist_rows);
        }
    }

    fn on_exit(&mut self, _gl: Option<&glow::Context>) {
        if let Some(perf) = &mut self.perf {
            perf.finish();
        }
        // Keep the exact position of the closing file.
        self.save_resume_now();
        // Flush UI state and the window geometry once, at shutdown.
        if !self.window_maximized && !self.checkables.fullscreen {
            if let Some(rect) = self.last_window_rect {
                self.settings.set(
                    "window/normalGeometry",
                    format!(
                        "{:.0},{:.0},{:.0},{:.0}",
                        rect.min.x,
                        rect.min.y,
                        rect.width(),
                        rect.height()
                    ),
                );
            }
        }
        let checkables = &self.checkables;
        let order = &self.playlist_order;
        let volume = self.player.volume();
        let speed = self.player.speed();
        let state = &mut self.ui_state;
        state.set(ui_state::TOOLBARS_VISIBLE, UiValue::Bool(checkables.toolbars));
        state.set(ui_state::PLAYLIST_VISIBLE, UiValue::Bool(checkables.playlist));
        state.set(ui_state::MENU_BAR_VISIBLE, UiValue::Bool(checkables.menu_bar));
        state.set(ui_state::MINIMAL_MODE, UiValue::Bool(checkables.minimal_mode));
        state.set(ui_state::FULLSCREEN, UiValue::Bool(checkables.fullscreen));
        state.set(ui_state::ALWAYS_ON_TOP, UiValue::Bool(checkables.always_on_top));
        state.set(ui_state::PANSCAN, UiValue::Bool(checkables.panscan));
        state.set(ui_state::MUTE, UiValue::Bool(checkables.mute));
        state.set(
            ui_state::REPEAT_MODE,
            UiValue::Int(i64::from(order.repeat_mode().as_i32())),
        );
        state.set(ui_state::SHUFFLE, UiValue::Bool(order.shuffle()));
        state.set(ui_state::STOP_AFTER_CURRENT, UiValue::Bool(order.stop_after_current()));
        state.set(ui_state::VOLUME, UiValue::Int(i64::from(volume)));
        state.set(ui_state::SPEED, UiValue::Double(speed));
        self.ui_state.save(&mut self.settings);
        let _ = self.settings.save();
    }
}

/// Whether a (re)loaded file is the media the storyboard already belongs to.
/// Replaying the same file keeps the decoded thumbnails; a different file
/// (or none) forces a fresh storyboard.
fn storyboard_reusable(storyboard_key: Option<&str>, media_path: Option<&str>) -> bool {
    match (storyboard_key, media_path) {
        (Some(key), Some(path)) => key == crate::file_id::key_for(Path::new(path)),
        _ => false,
    }
}

/// A panel-edge drag: the video area changed while the pointer is down.
fn is_resizing(pointer_down: bool, last_width: Option<f32>, width: f32) -> bool {
    pointer_down && last_width.is_some_and(|last| (last - width).abs() > 0.5)
}

/// The file dialog is done (cancelled or fully consumed): the purpose must
/// not survive it.
fn file_dialog_finished(state: &egui_file_dialog::DialogState) -> bool {
    matches!(
        state,
        egui_file_dialog::DialogState::Closed | egui_file_dialog::DialogState::Cancelled
    )
}

/// Width to persist once a resize has been idle long enough (taken once).
fn settled_width(now: Instant, changed_at: Option<Instant>, width: f32) -> Option<f32> {
    let changed_at = changed_at?;
    (now.saturating_duration_since(changed_at) >= Duration::from_millis(500)).then_some(width)
}

/// Playlist entry to reload when an action needs a loaded file again
/// (`current`, else the first entry), or None when idle with nothing to play.
fn reload_target(idle: bool, current: Option<usize>, playlist_len: usize) -> Option<usize> {
    if !idle {
        return None;
    }
    current.or((playlist_len > 0).then_some(0))
}

/// Target to paint while a reloaded file still owes an explicit seek: only
/// for the entry it was requested on.
fn pending_seek_target(pending: Option<(usize, f64)>, current: Option<usize>) -> Option<f64> {
    match pending {
        Some((index, target)) if Some(index) == current => Some(target),
        _ => None,
    }
}

/// Parse a stored `x,y,w,h` window geometry.
fn parse_geometry(text: &str) -> Option<(egui::Pos2, egui::Vec2)> {
    let values: Vec<f32> = text
        .split(',')
        .map(|part| part.trim().parse::<f32>().ok())
        .collect::<Option<Vec<f32>>>()?;
    match values.as_slice() {
        [x, y, w, h] if *w > 0.0 && *h > 0.0 => Some((egui::pos2(*x, *y), egui::vec2(*w, *h))),
        _ => None,
    }
}

/// Run the egui app with the given settings, optional startup file path,
/// fullscreen/pause flags and initialized player backend.
pub fn run(
    settings: Settings,
    paths: Vec<String>,
    fullscreen_at_startup: bool,
    pause_at_startup: bool,
    player: Player,
    forwarded_paths: Option<std::sync::mpsc::Receiver<Vec<PathBuf>>>,
) {
    // The whole window frame is drawn by egui (PhotoCraft-style), so the
    // native decorations are disabled and custom resize handles are used.
    let startup_state = UiState::load(&settings);
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_decorations(false)
        // The layout contract's floor: below this no region can keep its
        // minimum, so the window itself must not get smaller.
        .with_min_inner_size(crate::ui::layout::MIN_WINDOW_SIZE)
        .with_inner_size([900.0, 600.0]);
    if let Some((position, size)) =
        parse_geometry(settings.get("window/normalGeometry").unwrap_or(""))
    {
        viewport = viewport.with_position(position).with_inner_size(size);
    }
    if startup_state.bool(ui_state::ALWAYS_ON_TOP) {
        viewport = viewport.with_always_on_top();
    }
    if fullscreen_at_startup {
        viewport = viewport.with_fullscreen(true);
    }
    let startup_always_on_top = startup_state.bool(ui_state::ALWAYS_ON_TOP);
    let native_options = eframe::NativeOptions {
        viewport,
        // eframe's default features include wgpu, and with both backends
        // compiled it picks wgpu - whose CreationContext has no GL context,
        // so the mpv OpenGL render context could never be created.
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let result = eframe::run_native(
        "vidcraft",
        native_options,
        Box::new(move |cc| {
            crate::fonts::install(&cc.egui_ctx);
            // mpv events arrive on its own thread; wake the UI so a new file
            // starts rendering even when the pointer is outside the window.
            crate::player::event_loop::set_repaint_context(cc.egui_ctx.clone());
            let mut app = VidCraftApp::new(settings, player)
                .with_paths(paths)
                .with_forwarded_paths(forwarded_paths)
                .with_startup_flags(pause_at_startup);
            app.applied_always_on_top = startup_always_on_top;
            if fullscreen_at_startup {
                // The viewport is already fullscreen: don't toggle it again.
                app.applied_fullscreen = true;
                app.checkables.fullscreen = true;
            }
            app.attach_gl(cc.gl.clone(), cc.get_proc_address.clone());
            Ok(Box::new(app))
        }),
    );
    if let Err(error) = result {
        eprintln!("vidcraft: failed to start window: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fullscreen_cursor_hides_after_three_seconds_and_returns_on_move() {
        let base = Instant::now();
        let mut state = CursorAutohide::default();
        let pos = egui::pos2(100.0, 100.0);
        // First frame: no change, a repaint is scheduled for the hide.
        let (change, repaint) = state.update(base, Some(pos), true);
        assert_eq!(change, None);
        assert_eq!(repaint, Some(CursorAutohide::IDLE));
        // Still for 2 s: still visible.
        let (change, _) = state.update(base + Duration::from_secs(2), Some(pos), true);
        assert_eq!(change, None);
        // 3 s without movement: hide.
        let (change, _) = state.update(base + Duration::from_secs(3), Some(pos), true);
        assert_eq!(change, Some(false));
        // Anything later stays hidden until a move.
        let (change, _) = state.update(base + Duration::from_secs(9), Some(pos), true);
        assert_eq!(change, None);
        // A move shows it again and restarts the timer.
        let (change, repaint) = state.update(
            base + Duration::from_secs(10),
            Some(pos + egui::vec2(5.0, 0.0)),
            true,
        );
        assert_eq!(change, Some(true));
        assert_eq!(repaint, Some(CursorAutohide::IDLE));
        let (change, _) = state.update(base + Duration::from_secs(13), Some(pos + egui::vec2(5.0, 0.0)), true);
        assert_eq!(change, Some(false));
    }

    #[test]
    fn leaving_fullscreen_restores_the_cursor() {
        let base = Instant::now();
        let mut state = CursorAutohide::default();
        let pos = egui::pos2(10.0, 10.0);
        let _ = state.update(base, Some(pos), true);
        let _ = state.update(base + Duration::from_secs(4), Some(pos), true);
        // Hidden while fullscreen...
        assert!(state.hidden);
        // ...shown again as soon as fullscreen ends.
        let (change, repaint) = state.update(base + Duration::from_secs(5), Some(pos), false);
        assert_eq!(change, Some(true));
        assert_eq!(repaint, None);
        assert!(!state.hidden);
    }

    #[test]
    fn drag_preview_target_only_when_storyboard_disabled_and_dragging() {
        assert_eq!(drag_preview_target(true, true, Some(12.0)), None);
        assert_eq!(drag_preview_target(false, false, Some(12.0)), None);
        assert_eq!(drag_preview_target(false, true, None), None);
        assert_eq!(drag_preview_target(false, true, Some(12.0)), Some(12.0));
    }

    #[test]
    fn parse_geometry_accepts_stored_rects() {
        assert_eq!(
            parse_geometry("10,20,800,600"),
            Some((egui::pos2(10.0, 20.0), egui::vec2(800.0, 600.0)))
        );
        assert_eq!(parse_geometry(""), None);
        assert_eq!(parse_geometry("1,2,3"), None);
        assert_eq!(parse_geometry("1,2,0,4"), None);
        assert_eq!(parse_geometry("a,b,c,d"), None);
    }

    #[test]
    fn seek_handoff_waits_for_playback_restart_or_the_timeout() {
        let now = Instant::now();
        let handoff = SeekHandoff::new(now, true);
        // mpv is still seeking: keep the overlay even if time-pos moved.
        assert!(!handoff.ready(now, true));
        // Playback restarted: the new frame is on screen.
        assert!(handoff.ready(now + Duration::from_millis(100), false));
        // Or the safety timeout wins and the overlay must still go away.
        assert!(!handoff.ready(now + Duration::from_millis(100), true));
        assert!(handoff.ready(now + SeekHandoff::TIMEOUT, true));
    }

    #[test]
    fn storyboard_is_reused_only_for_the_same_media() {
        let key = crate::file_id::key_for(Path::new("/media/some-video.mkv"));
        // Replay of the same file keeps the decoded storyboard.
        assert!(storyboard_reusable(Some(&key), Some("/media/some-video.mkv")));
        // A different file, no storyboard, or no media never reuses it.
        assert!(!storyboard_reusable(Some(&key), Some("/media/other.mkv")));
        assert!(!storyboard_reusable(None, Some("/media/some-video.mkv")));
        assert!(!storyboard_reusable(Some(&key), None));
    }

    #[test]
    fn the_first_frame_is_released_by_a_frame_or_the_deadline() {
        let start = Instant::now();
        let deadline = start + AUTOPLAY_WAIT;
        assert!(!autoplay_ready(false, start, deadline));
        assert!(autoplay_ready(true, start, deadline));
        assert!(autoplay_ready(false, deadline, deadline));
    }

    #[test]
    fn the_pause_indicator_ignores_transitions_and_the_end() {
        // A deliberate pause is shown.
        assert!(shows_pause_indicator(false, false, true));
        // The held first frame of a media switch is not.
        assert!(!shows_pause_indicator(true, false, true));
        // Playing or ended: not shown.
        assert!(!shows_pause_indicator(false, false, false));
        assert!(!shows_pause_indicator(false, true, true));
    }

    #[test]
    fn the_playlist_width_is_persisted_after_the_drag() {
        let start = Instant::now();
        assert_eq!(settled_width(start, Some(start), 300.0), None);
        assert_eq!(
            settled_width(start + Duration::from_millis(600), Some(start), 300.0),
            Some(300.0)
        );
        assert_eq!(settled_width(start, None, 300.0), None);
    }

    #[test]
    fn a_finished_file_dialog_never_keeps_its_purpose() {
        use egui_file_dialog::DialogState;
        assert!(file_dialog_finished(&DialogState::Closed));
        // Escape sets Cancelled, not Closed.
        assert!(file_dialog_finished(&DialogState::Cancelled));
        assert!(!file_dialog_finished(&DialogState::Open));
        assert!(!file_dialog_finished(&DialogState::Picked(
            std::path::PathBuf::from("/media/a.mp4")
        )));
    }

    #[test]
    fn resizing_needs_a_width_change_while_pressed() {
        assert!(is_resizing(true, Some(900.0), 850.0));
        assert!(!is_resizing(false, Some(900.0), 850.0));
        // Sub-pixel jitter is not a resize.
        assert!(!is_resizing(true, Some(900.0), 900.2));
        assert!(!is_resizing(true, None, 900.0));
    }

    #[test]
    fn reload_target_only_applies_when_idle_and_something_is_playable() {
        assert_eq!(reload_target(false, Some(2), 5), None);
        assert_eq!(reload_target(true, Some(2), 5), Some(2));
        assert_eq!(reload_target(true, None, 5), Some(0));
        assert_eq!(reload_target(true, None, 0), None);
    }

    #[test]
    fn pending_seek_is_painted_only_for_its_entry() {
        assert_eq!(pending_seek_target(Some((2, 42.0)), Some(2)), Some(42.0));
        assert_eq!(pending_seek_target(Some((2, 42.0)), Some(3)), None);
        assert_eq!(pending_seek_target(None, Some(2)), None);
    }


}
