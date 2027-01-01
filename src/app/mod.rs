//! Composition root: `VidCraftApp` (plain struct) and the thin eframe run
//! loop. Menus, toolbars, status bar, video underlay, transport, seek bar and
//! the playlist dock are built from ActionMetadata / pure policy modules.

use std::ffi::{c_void, CStr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::actions::CheckableState;
use crate::input_flow::{self, InputFacts, InputFlow};
use crate::jobs::JobRequest;
use crate::playlist::order::{PlaybackEndReason, RepeatMode};
use crate::player::renderer::Renderer;
use crate::player::types::{EndReason, PlaybackState};
use crate::player::Player;
use crate::settings::Settings;
use crate::update;

use crate::ui::control_panel::{self, ControlPanelState, PlacementMode};
use crate::ui::dialogs;
use crate::ui::video_surface::{ClickGestureRecognizer, Gesture};
use crate::ui_state::{self, UiState, UiValue};

type ProcAddress = Arc<dyn Fn(&CStr) -> *const c_void + Send + Sync>;

mod seek;
mod playlist;
mod chrome;
mod frame;
mod storyboard;
mod subtitle;
mod video;
mod visualizer;
pub(crate) mod eq;

use chrome::DialogPurpose;
use crate::settings::keys;

/// Plain composition-root struct. `renderer` is declared before `player` so
/// the render context is freed before the mpv handle (render.h requirement).
pub struct VidCraftApp {
    renderer: Option<Renderer>,
    /// EQ worker must be dropped before `player` destroys the mpv handle.
    eq: eq::EqController,
    player: Player,
    settings: Settings,
    checkables: CheckableState,
    gl: Option<Arc<glow::Context>>,
    proc_address: Option<ProcAddress>,
    gesture: ClickGestureRecognizer,
    seek: seek::SeekController,
    /// Video surface rect of the last frame (tooltip miniature sizing).
    last_video_rect: Option<egui::Rect>,
    /// Tracks interactive video resizes (full rect + viewport) so mpv keeps its
    /// render size stable during the drag and reconfigures once after it settles.
    video_resize: crate::app::video::ResizeTracker,
    /// Animated play indicator shown while paused.
    pause_indicator: crate::ui::video_surface::PauseIndicator,
    /// Deadline of the held first frame after a media switch: playback is
    /// released when a frame is ready (or the deadline passes).
    pending_autoplay: Option<Instant>,
    storyboard: storyboard::StoryboardController,
    zoom: f64,
    playlist: playlist::PlaylistController,
    chrome: chrome::WindowChrome,
    ui_state: UiState,
    last_ui_persist: Instant,
    pause_at_startup: bool,
    control_panel_state: ControlPanelState,
    /// Per-frame input normalization and focus/shortcut policy.
    input_flow: InputFlow,
    perf: Option<crate::perf::PerfRecorder>,
    /// Desktop media controls (MPRIS over D-Bus), off if unavailable.
    mpris: Option<crate::mpris::Mpris>,
    subtitle: subtitle::SubtitleController,
    visualizer: visualizer::VisualizerController,
    eq_panel_open: bool,
    updater: update::Updater,
    /// The user may hide the download progress window while the download continues.
    update_progress_hidden: bool,
}

/// Zoom factor per step (source `DisplayController::kZoomStep`).
/// How long a media switch may hold its first frame before starting anyway.
const AUTOPLAY_WAIT: Duration = Duration::from_millis(1000);

/// The held first frame is released when a frame is ready or time is up.
fn autoplay_ready(frame_ready: bool, now: Instant, deadline: Instant) -> bool {
    frame_ready || now >= deadline
}

/// The P indicator belongs to a deliberate pause: not while a media switch
/// holds its first frame, and not at the end of a file.
fn shows_pause_indicator(pending_autoplay: bool, idle: bool, paused: bool) -> bool {
    !pending_autoplay && !idle && paused
}

const ZOOM_STEP: f64 = 1.25;
/// Bounds of the zoom factor (1.0 = fit).
const ZOOM_RANGE: std::ops::RangeInclusive<f64> = 0.25..=8.0;

impl VidCraftApp {
    /// `ui_state` is loaded once by `run` (it also sizes the viewport) and
    /// handed over here instead of being read from disk twice.
    pub fn new(settings: Settings, mut player: Player, ui_state: UiState) -> Self {
        // Restore the persisted UI state into the live widgets/player.
        let _ = player.set_volume(ui_state.int(ui_state::VOLUME) as i32);
        let _ = player.set_mute(ui_state.bool(ui_state::MUTE));
        let _ = player.set_speed(ui_state.double(ui_state::SPEED));
        let mut checkables = CheckableState::new();
        checkables.mute = ui_state.bool(ui_state::MUTE);
        checkables.eq_enabled = settings.bool_setting(keys::EQ_ENABLED);
        checkables.toolbars = ui_state.bool(ui_state::TOOLBARS_VISIBLE);
        checkables.playlist = ui_state.bool(ui_state::PLAYLIST_VISIBLE);
        checkables.menu_bar = ui_state.bool(ui_state::MENU_BAR_VISIBLE);
        checkables.minimal_mode = ui_state.bool(ui_state::MINIMAL_MODE);
        checkables.fullscreen = ui_state.bool(ui_state::FULLSCREEN);
        checkables.panscan = ui_state.bool(ui_state::PANSCAN);
        checkables.always_on_top = ui_state.bool(ui_state::ALWAYS_ON_TOP);

        checkables.repeat =
            RepeatMode::from_i32(ui_state.int(ui_state::REPEAT_MODE) as i32)
                .unwrap_or(RepeatMode::Off);
        checkables.shuffle = ui_state.bool(ui_state::SHUFFLE);
        let subtitle = subtitle::SubtitleController::new(&settings, &mut player);
        let storyboard = storyboard::StoryboardController::new(&settings);
        let playlist = playlist::PlaylistController::new(&settings, &ui_state);
        let chrome = chrome::WindowChrome::new(&checkables);
        let visualizer = visualizer::VisualizerController::new(&settings);
        let eq = eq::EqController::new(&settings, &player);
        Self {
            renderer: None,
            eq,
            player,
            settings,
            checkables,
            gl: None,
            proc_address: None,
            gesture: ClickGestureRecognizer::new(),
            seek: seek::SeekController::new(),
            last_video_rect: None,
            video_resize: crate::app::video::ResizeTracker::new(Duration::from_millis(150)),
            pause_indicator: Default::default(),
            pending_autoplay: None,
            storyboard,
            zoom: 1.0,
            playlist,
            chrome,
            ui_state,
            last_ui_persist: Instant::now(),
            pause_at_startup: false,
            control_panel_state: ControlPanelState::default(),
            input_flow: InputFlow::default(),
            perf: crate::perf::PerfRecorder::from_env(),
            mpris: crate::mpris::Mpris::start(),
            subtitle,
            visualizer,
            eq_panel_open: false,
            updater: update::Updater::new(),
            update_progress_hidden: false,
        }
    }

    /// Startup flags from the environment/CLI (`PV_PAUSE`).
    pub fn with_startup_flags(mut self, pause_at_startup: bool) -> Self {
        self.pause_at_startup = pause_at_startup;
        self
    }

    pub fn with_paths(mut self, paths: Vec<String>) -> Self {
        self.playlist.startup_paths = paths;
        self
    }

    /// Receiver of paths forwarded by later launches (one-instance mode).
    pub fn with_forwarded_paths(
        mut self,
        forwarded: Option<std::sync::mpsc::Receiver<Vec<PathBuf>>>,
    ) -> Self {
        self.playlist.forwarded_paths = forwarded;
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
                            notify_error(status.message());
                        }
                    }
                }
            }
        }
    }

    // ----- playlist playback --------------------------------------------------

    /// Load and play one playlist item; the order records the new current.
    fn play_playlist_index(&mut self, index: usize) {
        // Remember where the outgoing file was before its state disappears.
        self.seek
            .save_resume_now(&mut self.settings, &self.player, &self.playlist.playlist);
        let Some(item) = self.playlist.playlist.item_at(index) else {
            return;
        };
        let path = item.path.clone();
        let audio_url = item.audio_url.clone();
        let title = item.title.clone();
        match self.player.load(&path, &audio_url) {
            Ok(()) => {
                self.playlist.playlist.set_current_index(Some(index));
                // Hold the first frame before starting: unpausing right after
                // loadfile played audio before the picture and skipped the
                // first frames. Released in the deferred phase once a frame
                // has been painted (or after AUTOPLAY_WAIT); an explicit
                // play/pause wins.
                let _ = self.player.pause();
                if let Some(renderer) = &self.renderer {
                    // A latch from the previous media must not release this one.
                    let _ = renderer.take_rendered_frame();
                }
                self.pending_autoplay = Some(Instant::now() + AUTOPLAY_WAIT);
                if self.playlist.recent.add(&path) {
                    self.playlist.persist_recent(&mut self.settings);
                }
                notify_info(format!("Playing {title}"));
            }
            Err(status) => notify_error(status.message()),
        }
    }

    fn play_next(&mut self, reason: PlaybackEndReason) {
        if self.playlist.playlist.current_index_i32() < 0 {
            if !self.playlist.playlist.is_empty() {
                self.play_playlist_index(0);
            }
            return;
        }
        let next = self.playlist.order.next(
            self.playlist.playlist.current_index_i32(),
            self.playlist.playlist.len() as i32,
            reason,
        );
        if let Some(index) = next {
            self.play_playlist_index(index as usize);
        }
    }

    fn play_previous(&mut self) {
        if self.playlist.playlist.current_index_i32() < 0 {
            if !self.playlist.playlist.is_empty() {
                self.play_playlist_index(0);
            }
            return;
        }
        let previous = self.playlist.order.previous(
            self.playlist.playlist.current_index_i32(),
            self.playlist.playlist.len() as i32,
            self.player.position(),
        );
        match previous {
            Some(index) if index == self.playlist.playlist.current_index_i32() => {
                let _ = self.player.seek_absolute(0.0, false);
            }
            Some(index) => self.play_playlist_index(index as usize),
            None => {}
        }
    }

    /// Append paths and start the first one when asked.
    fn open_paths(&mut self, paths: Vec<PathBuf>, play_first: bool) {
        if let Some(index) = self
            .playlist
            .open_paths(paths, play_first, &self.settings)
        {
            self.play_playlist_index(index);
        }
    }

    /// Append paths and start the newest (last added) item.
    fn open_paths_play_newest(&mut self, paths: Vec<PathBuf>) {
        if let Some(index) = self
            .playlist
            .open_paths_play_newest(paths, &self.settings)
        {
            self.play_playlist_index(index);
        }
    }

    fn handle_end_of_file(&mut self) {
        match self.player.take_end_reason() {
            Some(EndReason::Eof) => {
                // A finished video has nothing to resume. The last saved
                // position can be below the 95 % cutoff (the save tick may
                // have stopped before the end), so without this an already
                // watched video would reopen near its end.
                self.seek
                    .forget_resume_for_current(&mut self.settings, &self.playlist.playlist);
                self.play_next(PlaybackEndReason::EndOfFile);
            }
            Some(EndReason::Error) => notify_error("Playback failed"),
            _ => {}
        }
    }

    // ----- files, folders and jobs --------------------------------------------

    fn open_dialog(&mut self, purpose: DialogPurpose, ctx: &egui::Context) {
        self.chrome.open_dialog(purpose, ctx, &mut self.checkables);
    }

    /// Run the file dialog and dispatch the picked file to its subsystem.
    fn pump_file_dialog(&mut self, ctx: &egui::Context) {
        use chrome::FileAction;
        let action = self.chrome.pump_file_dialog(ctx, &self.settings);
        match action {
            Some(FileAction::OpenMedia(path)) => self.open_paths(vec![path], true),
            Some(FileAction::AddFiles(paths)) => self.open_paths(paths, false),
            Some(FileAction::OpenFolder(path)) => {
                self.playlist.start_open_paths(vec![path], &self.settings);
            }
            Some(FileAction::OpenSubtitle(path)) => self.subtitle.add_external(
                &path,
                &mut self.player,
                &mut self.checkables,
                &mut self.settings,
            ),
            Some(FileAction::LoadPlaylist(path)) => {
                self.playlist.jobs.spawn(JobRequest::LoadPlaylist {
                    path: path.to_string_lossy().into_owned(),
                });
            }
            Some(FileAction::SavePlaylist(path)) => {
                self.playlist.jobs.spawn(JobRequest::SavePlaylist {
                    path: path.to_string_lossy().into_owned(),
                    items: self.playlist.playlist.items().to_vec(),
                });
            }
            Some(FileAction::LoadEqPreset(path)) => {
                match crate::eq::store::load(&path) {
                    Ok(file) => {
                        let name = if file.name.trim().is_empty() { "Custom" } else { file.name.as_str() };
                        if let Err(err) = self.eq.apply_loaded(file.enabled, file.auto_preamp, file.preamp_db, file.bands, Some(name), &mut self.settings) {
                            notify_error(err);
                        } else {
                            self.checkables.eq_enabled = self.eq.state().enabled;
                            notify_info(format!("Đã nạp EQ preset: {name}"));
                        }
                    }
                    Err(err) => notify_error(err),
                }
            }
            Some(FileAction::SaveEqPreset(path)) => {
                let name = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("EQ preset");
                let file = crate::eq::store::EqFile::from_state(name, self.eq.state());
                match crate::eq::store::save(&path, &file) {
                    Ok(()) => notify_info(format!("Đã lưu EQ preset: {}", path.display())),
                    Err(err) => notify_error(err),
                }
            }
            None => {}
        }
    }
    /// Draw the auto-update dialog and apply its button actions.
    fn draw_update_dialog(&mut self, ctx: &egui::Context) {
        use dialogs::update::{show, UpdateAction};
        let action = show(
            ctx,
            &self.updater.state,
            self.updater.trigger,
            self.checkables.fullscreen,
            self.update_progress_hidden,
        );
        match action {
            UpdateAction::None => {}
            UpdateAction::Update => {
                // F8: a build that was not installed from a package can only
                // notify the user and open the Releases page.
                let Some(kind) = vidcraft_update::Kind::detect() else {
                    notify_error(
                        "Bản chạy này không được cài từ gói; hãy tải và cài tay từ trang Releases.",
                    );
                    if let Err(error) = crate::install::open_releases() {
                        notify_error(error);
                    }
                    self.updater.dismiss();
                    return;
                };
                let update::State::Available(release) = &self.updater.state else {
                    return;
                };
                let release = release.clone();
                self.update_progress_hidden = false;
                let dir = std::env::temp_dir().join("vidcraft-update");
                self.updater
                    .start_download(Some(ctx.clone()), release, kind, dir);
            }
            UpdateAction::InstallNow => {
                let update::State::Ready(path) = &self.updater.state else {
                    return;
                };
                let dir = path.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
                let Some(kind) = vidcraft_update::Kind::detect() else {
                    notify_error(
                        "Bản chạy này không được cài từ gói; hãy tải và cài tay từ trang Releases.",
                    );
                    if let Err(error) = crate::install::open_releases() {
                        notify_error(error);
                    }
                    self.updater.dismiss();
                    return;
                };
                let release = self.updater.current_release.clone();
                let Some(release) = release else {
                    self.updater.dismiss();
                    return;
                };
                self.updater
                    .start_install(Some(ctx.clone()), dir, kind, release);
            }
            UpdateAction::RemindLater => {
                self.updater.dismiss();
                self.update_progress_hidden = false;
            }
            UpdateAction::SkipVersion => {
                if let Some(version) = self.updater.available_version().cloned() {
                    self.settings
                        .set(keys::UPDATE_SKIPPED_VERSION, version.to_string());
                    let _ = self.settings.save();
                }
                self.updater.dismiss();
            }
            UpdateAction::Retry => {
                self.update_progress_hidden = false;
                self.updater.check(Some(ctx.clone()), update::Trigger::Manual);
            }
            UpdateAction::Dismiss => self.updater.dismiss(),
            UpdateAction::HideProgress => self.update_progress_hidden = true,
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
                "playback.seekBack5" => self.seek.seek_by(&self.player, -5.0),
                "playback.seekForward5" => self.seek.seek_by(&self.player, 5.0),
                "playback.seekBack1" => self.seek.seek_by(&self.player, -1.0),
                "playback.seekForward1" => self.seek.seek_by(&self.player, 1.0),
                "playback.seekStart" => self.seek_and_reload(0.0),
                "playback.seekEnd" => {
                    let end = self.player.duration();
                    self.seek_and_reload(end);
                }
                "playback.frameBack" => self.frame_step(false),
                "playback.frameForward" => self.frame_step(true),
                "playback.chapterPrev" => {
                    let _ = self.player.seek_chapter(-1);
                }
                "playback.chapterNext" => {
                    let _ = self.player.seek_chapter(1);
                }
                "playback.abLoop" => self.seek.cycle_ab(&mut self.player),
                "audio.volumeUp" => self.step_volume(1),
                "audio.volumeDown" => self.step_volume(-1),
                "audio.equalizer" => self.eq_panel_open = !self.eq_panel_open,
                "subtitle.next" => {
                    let _ = self.player.cycle_subtitle(true);
                    let sid = self.player.subtitle_id();
                    self.subtitle.select_track(sid, &mut self.player, &mut self.checkables, &mut self.settings);
                }
                "subtitle.previous" => {
                    let _ = self.player.cycle_subtitle(false);
                    let sid = self.player.subtitle_id();
                    self.subtitle.select_track(sid, &mut self.player, &mut self.checkables, &mut self.settings);
                }
                "subtitle.delayMinus" => self.subtitle.adjust_delay(-100, &mut self.player, &mut self.settings),
                "subtitle.delayPlus" => self.subtitle.adjust_delay(100, &mut self.player, &mut self.settings),
                "subtitle.delayReset" => {
                    let current = (self.player.subtitle_delay() * 1000.0).round() as i64;
                    self.subtitle.adjust_delay(-current, &mut self.player, &mut self.settings);
                }
                "subtitle.fontSizeUp" => self.subtitle.change_font_size(0.5, &mut self.player, &mut self.settings),
                "subtitle.fontSizeDown" => self.subtitle.change_font_size(-0.5, &mut self.player, &mut self.settings),
                "subtitle.openFile" => self.open_dialog(DialogPurpose::OpenSubtitle, ctx),
                "playlist.show" => self.checkables.playlist = !self.checkables.playlist,
                "file.openFile" => self.open_dialog(DialogPurpose::OpenMedia, ctx),
                "file.openFolder" => self.open_dialog(DialogPurpose::OpenFolder, ctx),
                "file.savePlaylist" => self.open_dialog(DialogPurpose::SavePlaylist, ctx),
                "file.openRecent" => {
                    // The menu is a submenu; as a shortcut it opens the most
                    // recent file.
                    if let Some(path) = self.playlist.recent.paths().first().cloned() {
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
                    self.seek.set_ab_a(&mut self.player, a);
                }
                "playback.abSetB" => {
                    let b = self.player.position();
                    self.seek.set_ab_b(&mut self.player, b);
                }
                "playback.abClear" => self.seek.clear_ab(&mut self.player),
                "file.openUrl" => {
                    self.chrome.leave_fullscreen_for_dialog(ctx, &mut self.checkables);
                    dialogs::open_url(&mut self.chrome.dialogs);
                }
                "playlist.add" => self.open_dialog(DialogPurpose::AddFiles, ctx),
                "playlist.remove" => {
                    if let Some(index) = self.playlist.panel.selected.take() {
                        let _ = self.playlist.playlist.remove_rows(index, 1);
                    } else if let Some(index) = self.playlist.playlist.current_index() {
                        let _ = self.playlist.playlist.remove_rows(index, 1);
                    }
                }
                "playlist.clear" => self.playlist.playlist.clear(),
                "playlist.sort" => {
                    self.playlist.apply_sort();
                    self.checkables.shuffle = self.playlist.order.shuffle();
                    self.playlist.persist_order_settings(&mut self.settings);
                }
                "tools.customizeToolbar" => {
                    self.chrome.leave_fullscreen_for_dialog(ctx, &mut self.checkables);
                    dialogs::open_toolbar_customization(&mut self.chrome.dialogs);
                }
                "tools.preferences" => {
                    self.chrome.leave_fullscreen_for_dialog(ctx, &mut self.checkables);
                    dialogs::open_preferences(&mut self.chrome.dialogs, &self.settings);
                }
                "help.checkForUpdate" => {
                    self.chrome.leave_fullscreen_for_dialog(ctx, &mut self.checkables);
                    self.update_progress_hidden = false;
                    self.updater.check(Some(ctx.clone()), update::Trigger::Manual);
                }
                "help.shortcuts" => {
                    self.chrome.leave_fullscreen_for_dialog(ctx, &mut self.checkables);
                    dialogs::open_shortcuts(&mut self.chrome.dialogs);
                }
                "help.about" => {
                    self.chrome.leave_fullscreen_for_dialog(ctx, &mut self.checkables);
                    dialogs::open_about(&mut self.chrome.dialogs);
                }
                "recent.clear" => {
                    if self.playlist.recent.clear() {
                        self.playlist.persist_recent(&mut self.settings);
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
                        self.subtitle.select_track(None, &mut self.player, &mut self.checkables, &mut self.settings);
                    } else if let Some(id) = other.strip_prefix("subtitle.sid:") {
                        if let Ok(id) = id.parse::<i64>() {
                            self.subtitle.select_track(Some(id), &mut self.player, &mut self.checkables, &mut self.settings);
                        }
                    } else if let Some(encoding) = other.strip_prefix("subtitle.encoding:") {
                        self.subtitle.set_encoding(encoding, &mut self.player, &mut self.settings, &mut self.checkables, &self.playlist.playlist);
                    } else if let Some(path) = other.strip_prefix("open:") {
                        self.open_paths(vec![PathBuf::from(path)], true);
                    }
                }
            }
        }
    }

    fn step_volume(&mut self, direction: i32) {
        let step = self.settings.int_setting(keys::AUDIO_VOLUME_STEP) as i32;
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
        notify_info(format!("Speed {speed:.2}x"));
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

    /// Keep checkable toggles in sync with the player and the playback order.
    fn sync_checkable_effects(&mut self, ctx: &egui::Context) {
        self.chrome.sync_effects(
            ctx,
            &mut self.checkables,
            &mut self.player,
            &mut self.settings,
        );
        self.subtitle
            .sync_visibility(&mut self.checkables, &mut self.player, &mut self.settings);
        if self.playlist.order.repeat_mode() != self.checkables.repeat {
            self.playlist.order.set_repeat_mode(self.checkables.repeat);
        }
        if self.playlist.order.shuffle() != self.checkables.shuffle {
            self.playlist.set_shuffle(self.checkables.shuffle);
        }
        self.checkables.shuffle = self.playlist.order.shuffle();
        self.playlist.persist_order_settings(&mut self.settings);
        if self.checkables.eq_enabled != self.eq.state().enabled {
            self.eq
                .set_enabled(self.checkables.eq_enabled, &mut self.settings);
        }
    }

    /// Push the live app state into the UI-state registry.
    fn sync_ui_state(&mut self) {
        let checkables = &self.checkables;
        let order = &self.playlist.order;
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
        self.playlist.order.set_repeat_mode(self.checkables.repeat);
        self.playlist.set_shuffle(self.checkables.shuffle);
        self.playlist.order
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
        // The playlist preview and dock widths settle into the config once
        // their drags stop.
        dirty |= self.playlist.persist_widths(now, &mut self.settings);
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
            if crate::subtitle::is_subtitle_extension(&path) {
                self.subtitle.add_external(&path, &mut self.player, &mut self.checkables, &mut self.settings);
            } else {
                media.push(path);
            }
        }
        if !media.is_empty() {
            if self.settings.bool_setting("multiInstance") {
                self.open_paths(media, true);
            } else {
                // One-window mode: keep what is playing and switch to the
                // newest dropped video.
                self.open_paths_play_newest(media);
            }
        }
    }

    fn handle_startup_path(&mut self) {
        let paths = self.playlist.take_startup_paths();
        if paths.is_empty() {
            return;
        }
        self.open_paths(paths, true);
        // PV_PAUSE applies once the startup file is loaded; a startup folder
        // scans asynchronously and is paused by the scan-completion handler.
        if self.pause_at_startup && !self.playlist.has_pending_scans() {
            self.pause_at_startup = false;
            self.pending_autoplay = None;
            let _ = self.player.pause();
        }
    }

    // ----- control panel ------------------------------------------------------

    /// Contents shared by the stacked panel and the overlay area: the seek bar
    /// above the transport row, then volume/mute handling.
    fn control_panel_contents(
        &mut self,
        ui: &mut egui::Ui,
        now: Instant,
        facts: InputFacts,
        seek_config: crate::ui::seek_bar::SeekBarConfig,
        storyboard_enabled: bool,
    ) {
        let reload = self.seek.seek_bar_ui(
            ui,
            now,
            facts,
            seek::SeekBarUi {
                player: &mut self.player,
                config: seek_config,
                storyboard_enabled,
                playlist: &self.playlist.playlist,
                ui_state: &mut self.ui_state,
                input_flow: &mut self.input_flow,
                panel_rect: self.control_panel_state.last_panel_rect(),
                last_video_rect: self.last_video_rect,
                storyboard: &mut self.storyboard.service,
                hover_thumbnail: &mut self.storyboard.hover_thumbnail,
                overlay_thumbnail: &mut self.storyboard.overlay_thumbnail,
            },
        );
        if let Some(index) = reload {
            self.play_playlist_index(index);
        }
        let playing = self.player.state() == PlaybackState::Playing;
        // The resume offer shares the transport row (after Shuffle): its
        // appearance never changes the control panel height.
        let changes = crate::ui::transport_panel::transport_panel(
            &mut self.checkables,
            ui,
            playing,
            self.player.volume(),
            self.seek.resume_offer,
        );
        if changes.start_over {
            let reload =
                self.seek
                    .start_over(&mut self.player, &mut self.settings, &self.playlist.playlist);
            if let Some(index) = reload {
                self.play_playlist_index(index);
            }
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
            self.chrome.applied_mute = mute;
            self.settings.set("mute", mute);
            let _ = self.settings.save();
        }
    }


    /// Play/pause that also works after the video ended: with nothing loaded
    /// it reloads the current entry and plays it from the start.
    fn toggle_play_pause(&mut self) {
        if let Some(index) = seek::reload_target(
            self.player.idle_active(),
            self.playlist.playlist.current_index(),
            self.playlist.playlist.len(),
        ) {
            self.play_playlist_index(index);
            return;
        }
        let _ = self.player.toggle_play_pause();
        // An explicit toggle wins over the held first frame.
        self.pending_autoplay = None;
    }

    /// Seek exactly, reloading the current entry when playback had ended.
    fn seek_and_reload(&mut self, target: f64) {
        if let Some(index) = self
            .seek
            .seek_to_exact(&mut self.player, target, &self.playlist.playlist)
        {
            self.play_playlist_index(index);
        }
    }

    /// Step one frame, pausing first (spec: frame step pauses).
    fn frame_step(&mut self, forward: bool) {
        let _ = self.player.pause();
        if self.player.frame_step(forward).is_err() {
            notify_error("Frame step failed");
        }
    }
    // ----- subtitles ----------------------------------------------------------

    /// A new video is ready in mpv: subtitle, seek and storyboard state all
    /// belong to the new file.
    fn on_video_loaded(&mut self) {
        self.subtitle.on_video_loaded(
            &mut self.player,
            &self.settings,
            &mut self.checkables,
            &self.playlist.playlist,
        );
        // Chapters, resume memory and pending seeks belong to the new file.
        self.seek.on_video_loaded(&self.player);
        self.storyboard.on_video_loaded(&self.settings, &self.playlist.playlist);
    }

    /// Dispatch the media actions bound in the shortcut table. Resolution and
    /// key consumption are owned by input_flow; only the effect stays here.
    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        // A dialog or an open menu owns the keys (menu navigation).
        let blocked = self.chrome.dialogs.any_open()
            || self.chrome.dialog_purpose.is_some()
            || self.chrome.context_menu.is_some()
            || egui::Popup::is_any_open(ctx);
        let probe = std::env::var_os("PV_SHORTCUT_PROBE").is_some();
        if probe && (blocked || ctx.text_edit_focused()) {
            eprintln!(
                "KEYS pass={} blocked={blocked} dialogs={} purpose={} menu={} popup={} text_focus={} focused={:?}",
                ctx.cumulative_pass_nr(),
                self.chrome.dialogs.any_open(),
                self.chrome.dialog_purpose.is_some(),
                self.chrome.context_menu.is_some(),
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

    // ----- desktop media controls (MPRIS) -------------------------------------

    /// Apply commands from the desktop media controls and publish our state.
    fn pump_mpris(&mut self, ctx: &egui::Context) {
        let commands = self.mpris.as_mut().map(|mpris| mpris.drain()).unwrap_or_default();
        for command in commands {
            self.apply_mpris_command(command, ctx);
        }
        let state = self.now_playing();
        let position = self.player.position();
        let art_needed = self
            .mpris
            .as_mut()
            .is_some_and(|mpris| mpris.art_needed(&state));
        // The title changes as soon as the playlist switches, but the
        // storyboard only follows on FILE_LOADED: taking its first keyframe
        // now would publish the previous video's image for the new track.
        let media_ready = self
            .playlist
            .playlist
            .current_item()
            .is_some_and(|item| self.storyboard.service.is_current_media(&item.path));
        let art = if art_needed && media_ready {
            self.storyboard.service.artwork_jpeg()
        } else {
            None
        };
        if let Some(mpris) = &mut self.mpris {
            mpris.publish(state, art);
            mpris.position(position);
        }
    }

    /// What MPRIS should show for the current media.
    fn now_playing(&self) -> crate::mpris::NowPlaying {
        use crate::mpris::{Loop, NowPlaying, Playback};

        let title = self
            .playlist
            .playlist
            .current_item()
            .map(|item| {
                if item.title.is_empty() {
                    item.path.clone()
                } else {
                    item.title.clone()
                }
            })
            .unwrap_or_default();
        let playback = match self.player.state() {
            PlaybackState::Playing => Playback::Playing,
            PlaybackState::Paused => Playback::Paused,
            _ => Playback::Stopped,
        };
        let loop_status = match self.playlist.order.repeat_mode() {
            RepeatMode::One => Loop::Track,
            RepeatMode::All => Loop::Playlist,
            RepeatMode::Off => Loop::None,
        };
        let duration = self.player.duration();
        let track_id = self
            .playlist
            .playlist
            .current_item()
            .map(|item| format!("/org/vidcraft/track/{}", item.id))
            .unwrap_or_else(|| "/org/mpris/MediaPlayer2/TrackList/NoTrack".to_string());
        NowPlaying {
            title,
            track_id,
            playback,
            length: (duration.is_finite() && duration > 0.0).then_some(duration),
            volume: self.player.volume() as f64 / 100.0,
            loop_status,
            shuffle: self.playlist.order.shuffle(),
        }
    }

    /// One command from a desktop media control.
    fn apply_mpris_command(&mut self, command: crate::mpris::Command, ctx: &egui::Context) {
        use crate::mpris::{Command, Loop};

        match command {
            Command::Play => {
                self.pending_autoplay = None;
                let _ = self.player.play();
            }
            Command::Pause => {
                let _ = self.player.pause();
            }
            Command::PlayPause => self.toggle_play_pause(),
            Command::Stop => {
                let _ = self.player.stop();
            }
            Command::Next => self.play_next(PlaybackEndReason::Manual),
            Command::Previous => self.play_previous(),
            Command::Seek(delta) => self.seek.seek_by(&self.player, delta),
            Command::SetPosition(position) => {
                self.seek_and_reload(position);
                if let Some(mpris) = &self.mpris {
                    mpris.seeked(position);
                }
            }
            Command::SetVolume(volume) => {
                let volume = (volume.clamp(0.0, 1.0) * 100.0).round() as i32;
                let _ = self.player.set_volume(volume);
                self.settings.set("volume", volume);
                let _ = self.settings.save();
            }
            Command::SetLoop(status) => {
                let mode = match status {
                    Loop::None => RepeatMode::Off,
                    Loop::Track => RepeatMode::One,
                    Loop::Playlist => RepeatMode::All,
                };
                self.checkables.repeat = mode;
                self.playlist.order.set_repeat_mode(mode);
                self.playlist.persist_order_settings(&mut self.settings);
            }
            Command::SetShuffle(shuffle) => {
                self.checkables.shuffle = shuffle;
                self.playlist.set_shuffle(shuffle);
                self.playlist.persist_order_settings(&mut self.settings);
            }
            Command::Raise => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            Command::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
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
        frame::frame(self, ui, frame);
    }

    fn on_exit(&mut self, _gl: Option<&glow::Context>) {
        // Kill any FFmpeg child of the visualizer before the process ends.
        self.visualizer.shutdown();
        self.eq.shutdown();
        if let Some(perf) = &mut self.perf {
            perf.finish();
        }
        // Keep the exact position of the closing file.
        self.seek
            .save_resume_now(&mut self.settings, &self.player, &self.playlist.playlist);
        // Flush UI state and the window geometry once, at shutdown.
        self.chrome
            .save_geometry(&mut self.settings, self.checkables.fullscreen);
        let checkables = &self.checkables;
        let order = &self.playlist.order;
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

/// Concise user-facing notice on stderr (the app has no in-window log).
pub(crate) fn notify_error(message: impl Into<String>) {
    eprintln!("vidcraft: {}", message.into());
}

pub(crate) fn notify_info(message: impl Into<String>) {
    eprintln!("vidcraft: {}", message.into());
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
        chrome::parse_geometry(settings.get(keys::WINDOW_NORMAL_GEOMETRY).unwrap_or(""))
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
            let mut app = VidCraftApp::new(settings, player, startup_state)
                .with_paths(paths)
                .with_forwarded_paths(forwarded_paths)
                .with_startup_flags(pause_at_startup);
            app.chrome.applied_always_on_top = startup_always_on_top;
            if fullscreen_at_startup {
                // The viewport is already fullscreen: don't toggle it again.
                app.chrome.applied_fullscreen = true;
                app.checkables.fullscreen = true;
            }
            app.attach_gl(cc.gl.clone(), cc.get_proc_address.clone());
            // F1: automatic check on launch when enabled (N4: fullscreen defers
            // the dialog, not the check itself).
            if app.settings.update_auto_check() {
                app.updater
                    .check(Some(cc.egui_ctx.clone()), update::Trigger::Auto);
            }
            Ok(Box::new(app))
        }),
    );
    if let Err(error) = result {
        eprintln!("vidcraft: failed to start window: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
#[path = "../tests/app.rs"]
mod tests;
