//! Player facade: commands/queries/state; drains mpv events.
//!
//! This is the single composition point over the mpv FFI bindings. All mpv
//! API calls happen on this (UI) thread; the wakeup callback only flips an
//! atomic flag (event_loop.rs) and events are drained via
//! event_loop::drain.

pub mod backend_options;
pub mod event_loop;
pub mod mpv;
pub mod renderer;
pub mod types;

use std::collections::HashMap;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use crate::player::mpv::{
    mpv_event, mpv_event_end_file, MPV_END_FILE_REASON_EOF, MPV_END_FILE_REASON_ERROR,
    MPV_END_FILE_REASON_QUIT, MPV_END_FILE_REASON_STOP, MPV_EVENT_END_FILE,
    MPV_EVENT_FILE_LOADED, MPV_EVENT_PLAYBACK_RESTART, MPV_EVENT_PROPERTY_CHANGE,
    MPV_FORMAT_DOUBLE,
};
use crate::player::types::{
    validate_ab_loop, validate_aspect, validate_pan, validate_rotation, validate_seek_absolute,
    validate_seek_relative, validate_speed, validate_volume, validate_zoom,
    EndReason as EndReasonT, LoopMode as LoopModeT, PlaybackState as PlaybackStateT,
    Status as StatusT, StatusCode,
};
use crate::subtitle::{self, SubtitlePrefs, SubtitleSource, SubtitleTrack};

/// Port of buildLoadArgs (src/backend/LoadArgs.h): single source of truth for
/// the mpv loadfile command.
pub fn build_load_args(path: &str, audio_url: &str) -> Vec<String> {
    if audio_url.is_empty() {
        return vec!["loadfile".to_string(), path.to_string(), "replace".to_string()];
    }
    vec![
        "loadfile".to_string(),
        path.to_string(),
        "replace".to_string(),
        "-1".to_string(),
        format!("audio-file={audio_url}"),
    ]
}

/// Normalize an engine timestamp for display and mapping: non-finite or
/// negative values become 0, everything else is kept. mpv already reports
/// file-relative times starting at 0, so nothing is subtracted here.
fn normalize_position(raw: f64) -> f64 {
    if raw.is_finite() {
        raw.max(0.0)
    } else {
        0.0
    }
}

/// Whether a play/pause toggle pauses: yes while playing (`pause` flag 0),
/// no while paused. Single source of truth for the toggle direction.
fn should_pause(paused: i32) -> bool {
    paused == 0
}

/// One chapter of the current file (mpv `chapter-list`).
#[derive(Debug, Clone, PartialEq)]
pub struct Chapter {
    pub time: f64,
    pub title: String,
}

/// Video picture geometry inside the render surface, in physical pixels,
/// exactly as mpv computed it. Margins are integers and can differ by one
/// pixel per side; an independent float fit cannot reproduce that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoPicture {
    pub surface_width: i64,
    pub surface_height: i64,
    pub margin_top: i64,
    pub margin_bottom: i64,
    pub margin_left: i64,
    pub margin_right: i64,
}

/// Player: facade over the libmpv handle.
pub struct Player {
    handle: *mut c_void,
    initialized: bool,
    state: PlaybackStateT,
    duration: f64,
    position: f64,
    volume: i32,
    mute: bool,
    speed: f64,
    title: String,
    idle: bool,
    seekable: bool,
    chapters: Vec<Chapter>,
    observed: HashMap<u64, String>,
    next_userdata: u64,
    last_position_signal: Instant,
    last_end_reason: Option<EndReasonT>,
    file_generation: u64,
    /// A seek command was issued and mpv has not reported playback restart.
    seeking: bool,
}

impl Player {
    pub fn new() -> Self {
        Self {
            handle: std::ptr::null_mut(),
            initialized: false,
            state: PlaybackStateT::Idle,
            duration: 0.0,
            position: 0.0,
            volume: 100,
            mute: false,
            speed: 1.0,
            title: String::new(),
            idle: true,
            seekable: true,
            chapters: Vec::new(),
            observed: HashMap::new(),
            next_userdata: 1,
            last_position_signal: Instant::now(),
            last_end_reason: None,
            file_generation: 0,
            seeking: false,
        }
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub fn raw_handle(&self) -> *mut c_void {
        self.handle
    }

    fn ensure_initialized(&self) -> Result<(), StatusT> {
        if self.initialized {
            Ok(())
        } else {
            Err(StatusT::error(
                StatusCode::Init,
                "backend not initialized",
            ))
        }
    }

    /// One-time initialization: create the handle, apply the option set
    /// (headless adds vo=null/ao=null), initialize the player, observe
    /// properties, request events and register the C-safe wakeup callback.
    pub fn initialize(&mut self, headless: bool) -> Result<(), StatusT> {
        if self.initialized {
            return Ok(());
        }
        let handle = mpv::create();
        if handle.is_null() {
            return Err(StatusT::error(StatusCode::Init, "mpv handle not initialized"));
        }
        // Options must be set before mpv_initialize.
        for (name, value) in backend_options::options_for(headless) {
            if mpv::set_option_string(handle, name, value) < 0 {
                mpv::destroy(handle);
                return Err(StatusT::error(
                    StatusCode::Init,
                    format!("setting mpv option '{name}' failed"),
                ));
            }
        }
        // Opt-in mpv diagnostics (PV_MPV_LOG), no cost when off.
        if std::env::var_os("PV_MPV_LOG").is_some() {
            let _ = mpv::set_option_string(handle, "log-file", "/tmp/pv-mpv.log");
            let _ = mpv::set_option_string(handle, "msg-level", "all=v");
        }
        // Opt-in JSON IPC for read-only measurement probes (Phase 3b frame-drop
        // counters). Must be set before mpv_initialize; no effect when unset.
        if let Ok(path) = std::env::var("PV_MPV_IPC") {
            let _ = mpv::set_option_string(handle, "input-ipc-server", &path);
        }
        let rc = mpv::initialize(handle);
        if rc < 0 {
            mpv::destroy(handle);
            let message = mpv::error_string(rc).unwrap_or_else(|| "unknown".to_string());
            return Err(StatusT::error(
                StatusCode::Init,
                format!("mpv_initialize failed: {message}"),
            ));
        }
        // Observe properties.
        let props = [
            "pause",
            "duration",
            "time-pos",
            "volume",
            "mute",
            "speed",
            "media-title",
            "idle-active",
            "seekable",
        ];
        for name in props {
            let format = if name == "time-pos" {
                MPV_FORMAT_DOUBLE
            } else {
                mpv::MPV_FORMAT_NONE
            };
            if mpv::observe_property(handle, self.next_userdata, name, format) < 0 {
                mpv::destroy(handle);
                return Err(StatusT::error(
                    StatusCode::Init,
                    format!("observing mpv property '{name}' failed"),
                ));
            }
            self.observed.insert(self.next_userdata, name.to_string());
            self.next_userdata += 1;
        }
        // Request events.
        for event in [MPV_EVENT_END_FILE, MPV_EVENT_FILE_LOADED, MPV_EVENT_PROPERTY_CHANGE] {
            if mpv::request_event(handle, event, 1) < 0 {
                mpv::destroy(handle);
                return Err(StatusT::error(
                    StatusCode::Init,
                    "requesting mpv event failed",
                ));
            }
        }
        // C4-safe wakeup callback.
        event_loop::set_wakeup_callback(handle);

        self.handle = handle;
        self.initialized = true;
        // Initialize caches from mpv (not 0/false guesses).
        self.refresh_cached_values();
        Ok(())
    }

    fn refresh_cached_values(&mut self) {
        let mut v = 0.0;
        if mpv::get_property_double(self.handle, "duration", &mut v) >= 0 {
            self.duration = v;
        }
        let mut v = 0.0;
        if mpv::get_property_double(self.handle, "volume", &mut v) >= 0 {
            self.volume = v.round() as i32;
        }
        let mut flag = 0;
        if mpv::get_property_flag(self.handle, "mute", &mut flag) >= 0 {
            self.mute = flag != 0;
        }
        let mut v = 1.0;
        if mpv::get_property_double(self.handle, "speed", &mut v) >= 0 {
            self.speed = v;
        }
        if let Some(title) = mpv::get_property_string(self.handle, "media-title") {
            self.title = title;
        }
        let mut flag = 1;
        if mpv::get_property_flag(self.handle, "idle-active", &mut flag) >= 0 {
            self.idle = flag != 0;
        }
        let mut flag = 1;
        if mpv::get_property_flag(self.handle, "seekable", &mut flag) >= 0 {
            self.seekable = flag != 0;
        }
        if self.idle {
            self.state = PlaybackStateT::Idle;
        } else {
            self.state = PlaybackStateT::Playing;
        }
    }

    /// Read the chapter list through the per-index property paths
    /// (`chapter-list/count`, `chapter-list/N/time|title`), which the mpv
    /// property system exposes without node parsing.
    fn read_chapters(&self) -> Vec<Chapter> {
        let mut count: i64 = 0;
        if mpv::get_property_int64(self.handle, "chapter-list/count", &mut count) < 0 || count <= 0 {
            return Vec::new();
        }
        let mut chapters = Vec::new();
        for index in 0..count.min(2000) {
            let mut time = 0.0;
            if mpv::get_property_double(
                self.handle,
                &format!("chapter-list/{index}/time"),
                &mut time,
            ) < 0
            {
                continue;
            }
            let title = mpv::get_property_string(
                self.handle,
                &format!("chapter-list/{index}/title"),
            )
            .unwrap_or_default();
            chapters.push(Chapter {
                time: normalize_position(time),
                title,
            });
        }
        chapters
    }

    // ----- commands ---------------------------------------------------------

    pub fn load(&mut self, path: &str, audio_url: &str) -> Result<(), StatusT> {
        if !self.initialized {
            return Err(StatusT::error(
                StatusCode::Init,
                "backend not initialized; call initialize() first",
            ));
        }
        let args = build_load_args(path, audio_url);
        let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        if mpv::command(self.handle, &arg_refs) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "mpv command failed"));
        }
        Ok(())
    }

    pub fn play(&mut self) -> Result<(), StatusT> {
        if !self.initialized {
            return Err(StatusT::error(StatusCode::Init, "backend not initialized"));
        }
        let rc = mpv::set_property_flag(self.handle, "pause", 0);
        if rc < 0 {
            return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'pause' failed"));
        }
        if !self.idle {
            self.state = PlaybackStateT::Playing;
        }
        Ok(())
    }

    pub fn pause(&mut self) -> Result<(), StatusT> {
        if !self.initialized {
            return Err(StatusT::error(StatusCode::Init, "backend not initialized"));
        }
        let rc = mpv::set_property_flag(self.handle, "pause", 1);
        if rc < 0 {
            return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'pause' failed"));
        }
        if !self.idle {
            self.state = PlaybackStateT::Paused;
        }
        Ok(())
    }

    pub fn toggle_play_pause(&mut self) -> Result<(), StatusT> {
        if !self.initialized {
            return Err(StatusT::error(StatusCode::Init, "backend not initialized"));
        }
        // Use the model state (synchronous) rather than the mpv pause flag so
        // Play works immediately after Stop, before the end-file event lands
        // (PlayerController::togglePlayPause).
        if matches!(self.state, PlaybackStateT::Stopped | PlaybackStateT::Idle) {
            return self.play();
        }
        let mut paused = 0;
        if mpv::get_property_flag(self.handle, "pause", &mut paused) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "getting mpv property 'pause' failed"));
        }
        if should_pause(paused) {
            self.pause()
        } else {
            self.play()
        }
    }

    pub fn stop(&mut self) -> Result<(), StatusT> {
        if !self.initialized {
            return Err(StatusT::error(StatusCode::Init, "backend not initialized"));
        }
        let arg_refs: Vec<&str> = vec!["stop"];
        if mpv::command(self.handle, &arg_refs) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "mpv command failed"));
        }
        Ok(())
    }

    pub fn seek_absolute(&mut self, seconds: f64, keyframes: bool) -> Result<(), StatusT> {
        validate_seek_absolute(seconds)?;
        let mode = if keyframes { "absolute+keyframes" } else { "absolute" };
        let args = ["seek".to_string(), format!("{seconds:.3}"), mode.to_string()];
        let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        if mpv::command(self.handle, &arg_refs) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "mpv command failed"));
        }
        // Cleared by MPV_EVENT_PLAYBACK_RESTART once the new frame is ready.
        self.seeking = true;
        Ok(())
    }

    pub fn seek_relative(&mut self, seconds: f64, keyframes: bool) -> Result<(), StatusT> {
        validate_seek_relative(seconds)?;
        let mode = if keyframes { "relative+keyframes" } else { "relative" };
        let args = ["seek".to_string(), format!("{seconds:.3}"), mode.to_string()];
        let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        if mpv::command(self.handle, &arg_refs) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "mpv command failed"));
        }
        self.seeking = true;
        Ok(())
    }

    /// Move to the previous/next chapter (`add chapter <delta>`).
    pub fn seek_chapter(&mut self, delta: i64) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        if self.chapters.is_empty() {
            return Ok(());
        }
        let delta = delta.to_string();
        if mpv::command(self.handle, &["add", "chapter", &delta]) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "mpv command failed"));
        }
        Ok(())
    }

    /// Step exactly one frame forward/back (the caller pauses first).
    pub fn frame_step(&mut self, forward: bool) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let command = if forward { "frame-step" } else { "frame-back-step" };
        if mpv::command(self.handle, &[command]) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "mpv command failed"));
        }
        Ok(())
    }

    pub fn set_volume(&mut self, volume: i32) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        validate_volume(volume)?;
        let value = volume as f64;
        if mpv::set_property_double(self.handle, "volume", value) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'volume' failed"));
        }
        self.volume = volume;
        Ok(())
    }

    pub fn set_mute(&mut self, muted: bool) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let flag = if muted { 1 } else { 0 };
        if mpv::set_property_flag(self.handle, "mute", flag) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'mute' failed"));
        }
        self.mute = muted;
        Ok(())
    }

    pub fn toggle_mute(&mut self) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let arg_refs: Vec<&str> = vec!["cycle", "mute"];
        if mpv::command(self.handle, &arg_refs) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "mpv command failed"));
        }
        Ok(())
    }

    pub fn set_speed(&mut self, speed: f64) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        validate_speed(speed)?;
        if mpv::set_property_double(self.handle, "speed", speed) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'speed' failed"));
        }
        self.speed = speed;
        Ok(())
    }

    pub fn set_loop_file(&mut self, mode: LoopModeT) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        if mpv::set_property_string(self.handle, "loop-playlist", "no") < 0 {
            return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'loop-playlist' failed"));
        }
        let value = if mode == LoopModeT::One { "inf" } else { "no" };
        if mpv::set_property_string(self.handle, "loop-file", value) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'loop-file' failed"));
        }
        Ok(())
    }

    pub fn set_ab_loop(&mut self, a: f64, b: f64, clear: bool) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        if clear {
            if mpv::set_property_string(self.handle, "ab-loop-a", "no") < 0 {
                return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'ab-loop-a' failed"));
            }
            if mpv::set_property_string(self.handle, "ab-loop-b", "no") < 0 {
                return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'ab-loop-b' failed"));
            }
            return Ok(());
        }
        validate_ab_loop(a, b)?;
        if mpv::set_property_double(self.handle, "ab-loop-a", a) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'ab-loop-a' failed"));
        }
        if mpv::set_property_double(self.handle, "ab-loop-b", b) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'ab-loop-b' failed"));
        }
        Ok(())
    }

    pub fn set_video_zoom(&mut self, zoom: f64) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        validate_zoom(zoom)?;
        let value = zoom - 1.0;
        if mpv::set_property_double(self.handle, "video-zoom", value) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'video-zoom' failed"));
        }
        Ok(())
    }

    pub fn set_video_pan(&mut self, x: f64, y: f64) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        validate_pan(x, y)?;
        if mpv::set_property_double(self.handle, "video-pan-x", x) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'video-pan-x' failed"));
        }
        if mpv::set_property_double(self.handle, "video-pan-y", y) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'video-pan-y' failed"));
        }
        Ok(())
    }

    pub fn set_panscan(&mut self, enabled: bool) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let value = if enabled { 1.0 } else { 0.0 };
        if mpv::set_property_double(self.handle, "panscan", value) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'panscan' failed"));
        }
        Ok(())
    }

    pub fn set_video_aspect(&mut self, aspect: &str) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        validate_aspect(aspect)?;
        let value = if aspect == "auto" { "no".to_string() } else { aspect.to_string() };
        if mpv::set_property_string(self.handle, "video-aspect-override", &value) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'video-aspect-override' failed"));
        }
        Ok(())
    }

    pub fn set_video_rotate(&mut self, degrees: i32) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        validate_rotation(degrees)?;
        if mpv::set_property_int64(self.handle, "video-rotate", degrees as i64) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'video-rotate' failed"));
        }
        Ok(())
    }

    pub fn set_osd(&mut self, enabled: bool) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let value = if enabled { "1" } else { "0" };
        if mpv::set_property_string(self.handle, "osd-level", value) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "setting mpv property 'osd-level' failed"));
        }
        Ok(())
    }

    // ----- subtitles ---------------------------------------------------------

    /// Counter incremented on every `FILE_LOADED`; the app applies per-video
    /// subtitle state when it changes.
    pub fn file_generation(&self) -> u64 {
        self.file_generation
    }

    /// A seek was issued and mpv has not reported `PLAYBACK_RESTART` yet: the
    /// new frame is not necessarily on screen.
    pub fn is_seeking(&self) -> bool {
        self.seeking
    }

    /// Exact picture rect mpv uses inside the render surface (`osd-dimensions`),
    /// in physical pixels. Read on demand: cheap, and it follows window resizes.
    pub fn video_picture(&self) -> Option<VideoPicture> {
        if self.handle.is_null() || !self.initialized {
            return None;
        }
        let read = |name: &str| -> Option<i64> {
            let mut value = 0i64;
            (mpv::get_property_int64(self.handle, name, &mut value) >= 0).then_some(value)
        };
        Some(VideoPicture {
            surface_width: read("osd-dimensions/w")?,
            surface_height: read("osd-dimensions/h")?,
            margin_top: read("osd-dimensions/mt")?,
            margin_bottom: read("osd-dimensions/mb")?,
            margin_left: read("osd-dimensions/ml")?,
            margin_right: read("osd-dimensions/mr")?,
        })
    }

    fn track_count(&self) -> i64 {
        mpv::get_property_string(self.handle, "track-list/count")
            .and_then(|value| value.parse().ok())
            .unwrap_or(0)
    }

    fn track_string(&self, index: i64, name: &str) -> Option<String> {
        mpv::get_property_string(self.handle, &format!("track-list/{index}/{name}"))
    }

    fn track_flag(&self, index: i64, name: &str) -> bool {
        let mut flag = 0;
        mpv::get_property_flag(self.handle, &format!("track-list/{index}/{name}"), &mut flag) >= 0
            && flag != 0
    }

    /// All subtitle tracks mpv knows about (embedded and external).
    pub fn subtitle_tracks(&self) -> Vec<SubtitleTrack> {
        if !self.initialized {
            return Vec::new();
        }
        let mut tracks = Vec::new();
        for index in 0..self.track_count() {
            if self.track_string(index, "type").as_deref() != Some("sub") {
                continue;
            }
            let Some(id) = self
                .track_string(index, "id")
                .and_then(|value| value.parse().ok())
            else {
                continue;
            };
            let path = self
                .track_string(index, "external-filename")
                .filter(|value| !value.is_empty())
                .map(std::path::PathBuf::from);
            let external = self.track_flag(index, "external") || path.is_some();
            let mut language = self
                .track_string(index, "lang")
                .filter(|value| !value.trim().is_empty());
            if language.is_none() {
                if let Some(path) = &path {
                    language = subtitle::language_from_filename(path);
                }
            }
            let (forced_name, sdh_name) = path
                .as_deref()
                .map(subtitle::flags_from_filename)
                .unwrap_or((false, false));
            tracks.push(SubtitleTrack {
                id,
                source: if external {
                    SubtitleSource::External
                } else {
                    SubtitleSource::Embedded
                },
                codec: self.track_string(index, "codec").unwrap_or_default(),
                language,
                title: self.track_string(index, "title").unwrap_or_default(),
                path,
                is_default: self.track_flag(index, "default"),
                is_forced: self.track_flag(index, "forced") || forced_name,
                is_sdh: self.track_flag(index, "hearing-impaired") || sdh_name,
            });
        }
        tracks
    }

    /// Language of the current (or first) audio track, for forced-subtitle
    /// decisions.
    pub fn audio_language(&self) -> Option<String> {
        if !self.initialized {
            return None;
        }
        let current = mpv::get_property_string(self.handle, "aid").and_then(|v| v.parse::<i64>().ok());
        let mut first = None;
        for index in 0..self.track_count() {
            if self.track_string(index, "type").as_deref() != Some("audio") {
                continue;
            }
            let language = self
                .track_string(index, "lang")
                .filter(|value| !value.trim().is_empty());
            let id = self.track_string(index, "id").and_then(|v| v.parse::<i64>().ok());
            if id == current {
                return language;
            }
            if first.is_none() {
                first = language;
            }
        }
        first
    }

    /// Current subtitle track id (`None` = off).
    pub fn subtitle_id(&self) -> Option<i64> {
        mpv::get_property_string(self.handle, "sid").and_then(|value| value.parse().ok())
    }

    pub fn subtitle_delay(&self) -> f64 {
        let mut value = 0.0;
        mpv::get_property_double(self.handle, "sub-delay", &mut value);
        value
    }

    pub fn subtitle_visible(&self) -> bool {
        let mut flag = 1;
        mpv::get_property_flag(self.handle, "sub-visibility", &mut flag);
        flag != 0
    }

    pub fn set_subtitle_visibility(&mut self, visible: bool) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        self.set_flag("sub-visibility", visible)
    }

    pub fn set_subtitle_track(&mut self, id: Option<i64>) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let value = id.map_or_else(|| "no".to_string(), |id| id.to_string());
        self.set_string("sid", &value)
    }

    /// mpv's `cycle sub` (forward) / `cycle sub down` (backward).
    pub fn cycle_subtitle(&mut self, forward: bool) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let args: &[&str] = if forward {
            &["cycle", "sub"]
        } else {
            &["cycle", "sub", "down"]
        };
        self.run_command(args)
    }

    pub fn set_subtitle_delay(&mut self, seconds: f64) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        self.set_double("sub-delay", seconds)
    }

    /// Extra bottom margin (mpv 720p-scaled units) so subtitles clear the
    /// control panel while it is visible.
    pub fn set_subtitle_margin_offset(&mut self, offset: i64) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        self.set_int("sub-margin-y-offset", offset)
    }

    pub fn adjust_subtitle_delay(&mut self, delta: f64) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let value = format!("{delta}");
        self.run_command(&["add", "sub-delay", &value])
    }

    pub fn set_subtitle_codepage(&mut self, codepage: &str) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        self.set_string("sub-codepage", codepage)
    }

    pub fn reload_subtitles(&mut self) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        self.run_command(&["sub-reload"])
    }

    /// Load an external subtitle file and select it.
    pub fn add_subtitle_file(
        &mut self,
        path: &str,
        title: Option<&str>,
        language: Option<&str>,
    ) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let mut args = vec!["sub-add", path, "select"];
        if let Some(title) = title {
            args.push(title);
            if let Some(language) = language {
                args.push(language);
            }
        }
        self.run_command(&args)
    }

    /// Set the subtitle search behavior once: exact same-name files plus the
    /// conventional `Subs/` and `Subtitles/` directories.
    pub fn configure_subtitle_defaults(&mut self) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        self.set_string("sub-auto", "fuzzy")?;
        for path in ["Subs", "Subtitles"] {
            self.run_command(&["change-list", "sub-file-paths", "append", path])?;
        }
        Ok(())
    }

    /// Push the global subtitle preferences to mpv. Track/visibility/delay are
    /// per-video and are handled separately.
    pub fn apply_subtitle_prefs(&mut self, prefs: &SubtitlePrefs) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let languages = prefs.preferred_languages().join(",");
        self.set_string("slang", &languages)?;
        if prefs.font.trim().is_empty() {
            self.set_string("sub-font", "sans-serif")?;
        } else {
            self.set_string("sub-font", prefs.font.trim())?;
        }
        self.set_double("sub-font-size", prefs.mpv_font_size())?;
        self.set_string("sub-color", &prefs.mpv_text_color())?;
        self.set_double("sub-outline-size", prefs.mpv_outline())?;
        self.set_string("sub-outline-color", &prefs.mpv_outline_color())?;
        self.set_string("sub-back-color", &prefs.mpv_back_color())?;
        self.set_int("sub-margin-y", prefs.mpv_margin_y())?;
        self.set_string("sub-ass-override", prefs.mpv_ass_override())
    }

    fn run_command(&mut self, args: &[&str]) -> Result<(), StatusT> {
        if mpv::command(self.handle, args) < 0 {
            return Err(StatusT::error(StatusCode::Internal, "mpv command failed"));
        }
        Ok(())
    }

    fn set_string(&mut self, name: &str, value: &str) -> Result<(), StatusT> {
        if mpv::set_property_string(self.handle, name, value) < 0 {
            return Err(StatusT::error(
                StatusCode::Internal,
                format!("setting mpv property '{name}' failed"),
            ));
        }
        Ok(())
    }

    fn set_double(&mut self, name: &str, value: f64) -> Result<(), StatusT> {
        if mpv::set_property_double(self.handle, name, value) < 0 {
            return Err(StatusT::error(
                StatusCode::Internal,
                format!("setting mpv property '{name}' failed"),
            ));
        }
        Ok(())
    }

    fn set_int(&mut self, name: &str, value: i64) -> Result<(), StatusT> {
        if mpv::set_property_int64(self.handle, name, value) < 0 {
            return Err(StatusT::error(
                StatusCode::Internal,
                format!("setting mpv property '{name}' failed"),
            ));
        }
        Ok(())
    }

    fn set_flag(&mut self, name: &str, value: bool) -> Result<(), StatusT> {
        if mpv::set_property_flag(self.handle, name, i32::from(value)) < 0 {
            return Err(StatusT::error(
                StatusCode::Internal,
                format!("setting mpv property '{name}' failed"),
            ));
        }
        Ok(())
    }

    // ----- queries -----------------------------------------------------------

    pub fn state(&self) -> PlaybackStateT {
        self.state
    }

    pub fn position(&self) -> f64 {
        self.position
    }

    pub fn duration(&self) -> f64 {
        self.duration
    }

    /// Whether the loaded file can be seeked (mpv `seekable`).
    pub fn is_seekable(&self) -> bool {
        self.seekable
    }

    /// Chapters of the loaded file, in playback order.
    pub fn chapters(&self) -> &[Chapter] {
        &self.chapters
    }

    pub fn volume(&self) -> i32 {
        self.volume
    }

    pub fn mute(&self) -> bool {
        self.mute
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    pub fn media_title(&self) -> String {
        self.title.clone()
    }

    pub fn idle_active(&self) -> bool {
        self.idle
    }

    /// Take the reason of the last ended file, if one ended since the last
    /// call (the playlist sequencer uses it to advance on end-of-file).
    pub fn take_end_reason(&mut self) -> Option<EndReasonT> {
        self.last_end_reason.take()
    }

    /// Re-read `time-pos` from mpv (cheap property read). The event handler
    /// throttles position updates to 250 ms, which is too coarse to detect
    /// that a seek finished; the seek queue calls this before deciding.
    pub fn refresh_position(&mut self) {
        if self.handle.is_null() || !self.initialized {
            return;
        }
        let mut value = 0.0;
        if mpv::get_property_double(self.handle, "time-pos", &mut value) >= 0 {
            self.position = normalize_position(value);
        }
    }

    /// Drain pending mpv events on the UI thread (port of drainEvents).
    /// Returns whether any event was processed, so the caller can repaint.
    pub fn process_events(&mut self) -> bool {
        if self.handle.is_null() || !self.initialized {
            return false;
        }
        event_loop::take_wakeup_pending();
        let mut events = Vec::new();
        event_loop::drain(self.handle, |event| events.push(event));
        let processed = !events.is_empty();
        for event in events {
            self.handle_event(event);
        }
        processed
    }

    // ----- event handling ------------------------------------------------------

    fn handle_event(&mut self, ev: mpv_event) {
        match ev.event_id {
            MPV_EVENT_END_FILE => {
                if ev.data.is_null() {
                    return;
                }
                // A pending seek dies with the file; do not wait for a
                // playback restart that will never come.
                self.seeking = false;
                let end = unsafe { &*(ev.data as *const mpv_event_end_file) };
                let reason = match end.reason {
                    MPV_END_FILE_REASON_EOF => EndReasonT::Eof,
                    MPV_END_FILE_REASON_STOP => EndReasonT::Stop,
                    MPV_END_FILE_REASON_QUIT => EndReasonT::Quit,
                    MPV_END_FILE_REASON_ERROR => EndReasonT::Error,
                    _ => EndReasonT::Unknown,
                };
                self.last_end_reason = Some(reason);
                match reason {
                    EndReasonT::Stop => {
                        self.state = PlaybackStateT::Stopped;
                        self.idle = true;
                    }
                    _ => {
                        self.state = PlaybackStateT::Idle;
                        self.idle = true;
                    }
                }
                if reason == EndReasonT::Eof && self.duration > 0.0 {
                    // The file played to its end: the thumb belongs on the
                    // right edge, not at the last frame's timestamp.
                    self.position = self.duration;
                }
            }
            MPV_EVENT_FILE_LOADED => {
                self.position = 0.0;
                self.idle = false;
                self.state = PlaybackStateT::Playing;
                self.seeking = false;
                self.file_generation = self.file_generation.wrapping_add(1);
                let mut flag = 1;
                if mpv::get_property_flag(self.handle, "seekable", &mut flag) >= 0 {
                    self.seekable = flag != 0;
                }
                self.chapters = self.read_chapters();
            }
            MPV_EVENT_PROPERTY_CHANGE => {
                if ev.data.is_null() {
                    return;
                }
                let Some(name) = self.observed.get(&ev.reply_userdata).cloned() else {
                    return;
                };
                match name.as_str() {
                    "pause" => {
                        let mut flag = 0;
                        if mpv::get_property_flag(self.handle, "pause", &mut flag) >= 0 {
                            let paused = flag != 0;
                            if !self.idle {
                                self.state = if paused {
                                    PlaybackStateT::Paused
                                } else {
                                    PlaybackStateT::Playing
                                };
                            }
                        }
                    }
                    "duration" => {
                        let mut v = 0.0;
                        if mpv::get_property_double(self.handle, "duration", &mut v) >= 0 {
                            self.duration = v;
                        }
                    }
                    "time-pos" => {
                        // After the file ended the position is pinned to the
                        // end (the thumb must sit at max); a trailing event
                        // must not pull it back.
                        if self.idle {
                            return;
                        }
                        let now = Instant::now();
                        if now.duration_since(self.last_position_signal) >= Duration::from_millis(250) {
                            let mut v = 0.0;
                            if mpv::get_property_double(self.handle, "time-pos", &mut v) >= 0 {
                                self.last_position_signal = now;
                                self.position = normalize_position(v);
                            }
                        }
                    }
                    "volume" => {
                        let mut v = 0.0;
                        if mpv::get_property_double(self.handle, "volume", &mut v) >= 0 {
                            self.volume = v.round() as i32;
                        }
                    }
                    "mute" => {
                        let mut flag = 0;
                        if mpv::get_property_flag(self.handle, "mute", &mut flag) >= 0 {
                            self.mute = flag != 0;
                        }
                    }
                    "speed" => {
                        let mut v = 0.0;
                        if mpv::get_property_double(self.handle, "speed", &mut v) >= 0 {
                            self.speed = v;
                        }
                    }
                    "media-title" => {
                        if let Some(title) = mpv::get_property_string(self.handle, "media-title") {
                            self.title = title;
                        }
                    }
                    "idle-active" => {
                        let mut flag = 1;
                        if mpv::get_property_flag(self.handle, "idle-active", &mut flag) >= 0 {
                            self.idle = flag != 0;
                            if self.idle {
                                self.state = PlaybackStateT::Idle;
                            }
                        }
                    }
                    "seekable" => {
                        // Keep the last file's value while nothing is loaded:
                        // after the video ends the bar must stay usable (a
                        // seek then reloads the entry).
                        if self.idle {
                            return;
                        }
                        let mut flag = 1;
                        if mpv::get_property_flag(self.handle, "seekable", &mut flag) >= 0 {
                            self.seekable = flag != 0;
                        }
                    }
                    _ => {}
                }
            }
            MPV_EVENT_PLAYBACK_RESTART => {
                // The seek (or unpause) is complete: the new frame is ready.
                self.seeking = false;
            }
            _ => {}
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            mpv::destroy(self.handle);
        }
    }
}

impl Default for Player {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_load_args_without_audio() {
        assert_eq!(
            build_load_args("a.mp4", ""),
            vec!["loadfile", "a.mp4", "replace"]
        );
    }

    #[test]
    fn build_load_args_with_audio() {
        assert_eq!(
            build_load_args("v.mp4", "http://x/a.m4a"),
            vec![
                "loadfile",
                "v.mp4",
                "replace",
                "-1",
                "audio-file=http://x/a.m4a",
            ]
        );
    }

    #[test]
    fn play_pause_toggle_targets_the_opposite_state() {
        // Regression: playing must pause and paused must play.
        assert!(should_pause(0));
        assert!(!should_pause(1));
    }

    #[test]
    fn playback_restart_clears_the_seek_in_flight_flag() {
        let mut player = Player::new();
        player.seeking = true;
        player.handle_event(mpv::mpv_event {
            event_id: mpv::MPV_EVENT_PLAYBACK_RESTART,
            error: 0,
            reply_userdata: 0,
            data: std::ptr::null_mut(),
        });
        assert!(!player.is_seeking());
    }

    /// Manual probe: does a seek while paused report `PLAYBACK_RESTART`, and
    /// does `time-pos` reach the target before that? Needs real mpv + a file.
    #[test]
    #[ignore = "manual probe: needs PV_THUMB_PROBE=<media file>"]
    fn probe_seek_completion_signal() {
        let path = std::env::var("PV_THUMB_PROBE").expect("set PV_THUMB_PROBE");
        let mut player = Player::new();
        player.initialize(true).expect("headless init");
        player.load(&path, "").expect("load");
        let deadline = Instant::now() + Duration::from_secs(10);
        while player.duration() <= 0.0 && Instant::now() < deadline {
            player.process_events();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(player.duration() > 0.0, "file must load");
        // The scrub path pauses before seeking.
        player.pause().expect("pause");
        player.process_events();
        player.seek_absolute(20.0, false).expect("seek");
        let started = Instant::now();
        let (mut pos_at, mut restart_at) = (None, None);
        while started.elapsed() < Duration::from_secs(5) {
            player.process_events();
            player.refresh_position();
            if pos_at.is_none() && (player.position() - 20.0).abs() <= 0.05 {
                pos_at = Some(started.elapsed());
            }
            if !player.is_seeking() {
                restart_at = Some(started.elapsed());
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        eprintln!(
            "paused seek: time-pos hit target at {pos_at:?}, playback restart at {restart_at:?}"
        );
        assert!(restart_at.is_some(), "mpv must report playback restart");
    }

    /// Manual probe: how long mpv takes to actually resume after pause.
    #[test]
    #[ignore = "manual probe: needs PV_THUMB_PROBE=<media file>"]
    fn probe_resume_latency_after_pause() {
        let path = std::env::var("PV_THUMB_PROBE").expect("set PV_THUMB_PROBE");
        let mut player = Player::new();
        player.initialize(true).expect("headless init");
        player.load(&path, "").expect("load");
        let deadline = Instant::now() + Duration::from_secs(10);
        while player.duration() <= 0.0 && Instant::now() < deadline {
            player.process_events();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(player.duration() > 0.0, "file must load");
        std::thread::sleep(Duration::from_millis(500));
        player.pause().expect("pause");
        std::thread::sleep(Duration::from_millis(300));
        player.process_events();
        player.refresh_position();
        let before = player.position();
        let started = Instant::now();
        player.play().expect("play");
        let mut resumed_at = None;
        while started.elapsed() < Duration::from_secs(2) {
            player.process_events();
            player.refresh_position();
            if player.position() > before + 0.02 {
                resumed_at = Some(started.elapsed());
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        eprintln!("unpause: position advanced 20 ms after {resumed_at:?} (paused at {before})");
        assert!(resumed_at.is_some(), "playback must resume");
    }

    #[test]
    fn player_initializes_headless() {
        let mut player = Player::new();
        assert!(player.initialize(true).is_ok());
        assert!(player.is_initialized());
    }

    #[test]
    fn new_player_is_idle() {
        let player = Player::new();
        assert!(!player.is_initialized());
        assert_eq!(player.state(), PlaybackStateT::Idle);
        assert!(player.idle_active());
        assert_eq!(player.volume(), 100);
        assert_eq!(player.speed(), 1.0);
    }

    #[test]
    fn position_is_normalized_for_display() {
        assert_eq!(normalize_position(12.5), 12.5);
        assert_eq!(normalize_position(0.0), 0.0);
        // A timestamp that does not start at 0 is never made negative, and an
        // already-normalized 0 stays 0 (nothing is subtracted).
        assert_eq!(normalize_position(-1.0), 0.0);
        assert_eq!(normalize_position(f64::NAN), 0.0);
        assert_eq!(normalize_position(f64::INFINITY), 0.0);
    }

    #[test]
    fn end_of_file_puts_the_position_at_the_end() {
        let mut player = Player::new();
        player.initialize(true).unwrap();
        player.duration = 120.0;
        player.position = 119.4;
        let mut end = mpv_event_end_file {
            reason: MPV_END_FILE_REASON_EOF,
            error: 0,
            playlist_entry_id: 0,
            playlist_insert_id: 0,
            playlist_insert_num_entries: 0,
        };
        let event = mpv_event {
            event_id: MPV_EVENT_END_FILE,
            error: 0,
            reply_userdata: 0,
            data: std::ptr::addr_of_mut!(end) as *mut c_void,
        };
        player.handle_event(event);
        assert_eq!(player.position(), 120.0);
        assert!(player.idle_active());
    }
}
