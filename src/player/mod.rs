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
    MPV_EVENT_FILE_LOADED, MPV_EVENT_PROPERTY_CHANGE, MPV_FORMAT_DOUBLE,
};
use crate::player::types::{
    validate_ab_loop, validate_aspect, validate_pan, validate_rotation, validate_seek_absolute,
    validate_seek_relative, validate_speed, validate_volume, validate_zoom,
    EndReason as EndReasonT, LoopMode as LoopModeT, PlaybackState as PlaybackStateT,
    Status as StatusT, StatusCode,
};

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

/// Whether a play/pause toggle pauses: yes while playing (`pause` flag 0),
/// no while paused. Single source of truth for the toggle direction.
fn should_pause(paused: i32) -> bool {
    paused == 0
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
    observed: HashMap<u64, String>,
    next_userdata: u64,
    last_position_signal: Instant,
    last_end_reason: Option<EndReasonT>,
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
            observed: HashMap::new(),
            next_userdata: 1,
            last_position_signal: Instant::now(),
            last_end_reason: None,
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
        if self.idle {
            self.state = PlaybackStateT::Idle;
        } else {
            self.state = PlaybackStateT::Playing;
        }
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
            }
            MPV_EVENT_FILE_LOADED => {
                self.position = 0.0;
                self.idle = false;
                self.state = PlaybackStateT::Playing;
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
                        let now = Instant::now();
                        if now.duration_since(self.last_position_signal) >= Duration::from_millis(250) {
                            let mut v = 0.0;
                            if mpv::get_property_double(self.handle, "time-pos", &mut v) >= 0 {
                                self.last_position_signal = now;
                                self.position = v;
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
                    _ => {}
                }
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
}
