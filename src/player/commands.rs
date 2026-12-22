//! Player commands: playback, seeking, audio/video properties, and the
//! mpv command/property setters shared with the subtitle methods.

use super::mpv;
use super::types::{
    validate_ab_loop, validate_aspect, validate_pan, validate_rotation, validate_seek_absolute,
    validate_seek_relative, validate_speed, validate_volume, validate_zoom,
    PlaybackState as PlaybackStateT, Status as StatusT,
};
use super::core::Player;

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
pub(super) fn should_pause(paused: i32) -> bool {
    paused == 0
}

impl Player {
    // ----- commands ---------------------------------------------------------

    pub fn load(&mut self, path: &str, audio_url: &str) -> Result<(), StatusT> {
        if !self.initialized {
            return Err(StatusT::error(
                "backend not initialized; call initialize() first",
            ));
        }
        let args = build_load_args(path, audio_url);
        let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        if mpv::command(self.handle, &arg_refs) < 0 {
            return Err(StatusT::error("mpv command failed"));
        }
        Ok(())
    }

    pub fn play(&mut self) -> Result<(), StatusT> {
        if !self.initialized {
            return Err(StatusT::error("backend not initialized"));
        }
        let rc = mpv::set_property_flag(self.handle, "pause", 0);
        if rc < 0 {
            return Err(StatusT::error("setting mpv property 'pause' failed"));
        }
        if !self.idle {
            self.state = PlaybackStateT::Playing;
        }
        Ok(())
    }

    pub fn pause(&mut self) -> Result<(), StatusT> {
        if !self.initialized {
            return Err(StatusT::error("backend not initialized"));
        }
        let rc = mpv::set_property_flag(self.handle, "pause", 1);
        if rc < 0 {
            return Err(StatusT::error("setting mpv property 'pause' failed"));
        }
        if !self.idle {
            self.state = PlaybackStateT::Paused;
        }
        Ok(())
    }

    pub fn toggle_play_pause(&mut self) -> Result<(), StatusT> {
        if !self.initialized {
            return Err(StatusT::error("backend not initialized"));
        }
        // Use the model state (synchronous) rather than the mpv pause flag so
        // Play works immediately after Stop, before the end-file event lands
        // (PlayerController::togglePlayPause).
        if matches!(self.state, PlaybackStateT::Stopped | PlaybackStateT::Idle) {
            return self.play();
        }
        let mut paused = 0;
        if mpv::get_property_flag(self.handle, "pause", &mut paused) < 0 {
            return Err(StatusT::error("getting mpv property 'pause' failed"));
        }
        if should_pause(paused) {
            self.pause()
        } else {
            self.play()
        }
    }

    pub fn stop(&mut self) -> Result<(), StatusT> {
        if !self.initialized {
            return Err(StatusT::error("backend not initialized"));
        }
        let arg_refs: Vec<&str> = vec!["stop"];
        if mpv::command(self.handle, &arg_refs) < 0 {
            return Err(StatusT::error("mpv command failed"));
        }
        Ok(())
    }

    pub fn seek_absolute(&mut self, seconds: f64, keyframes: bool) -> Result<(), StatusT> {
        validate_seek_absolute(seconds)?;
        let mode = if keyframes { "absolute+keyframes" } else { "absolute" };
        let args = ["seek".to_string(), format!("{seconds:.3}"), mode.to_string()];
        let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        if mpv::command(self.handle, &arg_refs) < 0 {
            return Err(StatusT::error("mpv command failed"));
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
            return Err(StatusT::error("mpv command failed"));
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
            return Err(StatusT::error("mpv command failed"));
        }
        Ok(())
    }

    /// Step exactly one frame forward/back (the caller pauses first).
    pub fn frame_step(&mut self, forward: bool) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let command = if forward { "frame-step" } else { "frame-back-step" };
        if mpv::command(self.handle, &[command]) < 0 {
            return Err(StatusT::error("mpv command failed"));
        }
        Ok(())
    }

    pub fn set_volume(&mut self, volume: i32) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        validate_volume(volume)?;
        let value = volume as f64;
        if mpv::set_property_double(self.handle, "volume", value) < 0 {
            return Err(StatusT::error("setting mpv property 'volume' failed"));
        }
        self.volume = volume;
        Ok(())
    }

    pub fn set_mute(&mut self, muted: bool) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let flag = if muted { 1 } else { 0 };
        if mpv::set_property_flag(self.handle, "mute", flag) < 0 {
            return Err(StatusT::error("setting mpv property 'mute' failed"));
        }
        self.mute = muted;
        Ok(())
    }


    pub fn set_speed(&mut self, speed: f64) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        validate_speed(speed)?;
        if mpv::set_property_double(self.handle, "speed", speed) < 0 {
            return Err(StatusT::error("setting mpv property 'speed' failed"));
        }
        self.speed = speed;
        Ok(())
    }


    pub fn set_ab_loop(&mut self, a: f64, b: f64, clear: bool) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        if clear {
            if mpv::set_property_string(self.handle, "ab-loop-a", "no") < 0 {
                return Err(StatusT::error("setting mpv property 'ab-loop-a' failed"));
            }
            if mpv::set_property_string(self.handle, "ab-loop-b", "no") < 0 {
                return Err(StatusT::error("setting mpv property 'ab-loop-b' failed"));
            }
            return Ok(());
        }
        validate_ab_loop(a, b)?;
        if mpv::set_property_double(self.handle, "ab-loop-a", a) < 0 {
            return Err(StatusT::error("setting mpv property 'ab-loop-a' failed"));
        }
        if mpv::set_property_double(self.handle, "ab-loop-b", b) < 0 {
            return Err(StatusT::error("setting mpv property 'ab-loop-b' failed"));
        }
        Ok(())
    }

    pub fn set_video_zoom(&mut self, zoom: f64) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        validate_zoom(zoom)?;
        let value = zoom - 1.0;
        if mpv::set_property_double(self.handle, "video-zoom", value) < 0 {
            return Err(StatusT::error("setting mpv property 'video-zoom' failed"));
        }
        Ok(())
    }

    pub fn set_video_pan(&mut self, x: f64, y: f64) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        validate_pan(x, y)?;
        if mpv::set_property_double(self.handle, "video-pan-x", x) < 0 {
            return Err(StatusT::error("setting mpv property 'video-pan-x' failed"));
        }
        if mpv::set_property_double(self.handle, "video-pan-y", y) < 0 {
            return Err(StatusT::error("setting mpv property 'video-pan-y' failed"));
        }
        Ok(())
    }

    pub fn set_panscan(&mut self, enabled: bool) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        let value = if enabled { 1.0 } else { 0.0 };
        if mpv::set_property_double(self.handle, "panscan", value) < 0 {
            return Err(StatusT::error("setting mpv property 'panscan' failed"));
        }
        Ok(())
    }

    pub fn set_video_aspect(&mut self, aspect: &str) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        validate_aspect(aspect)?;
        let value = if aspect == "auto" { "no".to_string() } else { aspect.to_string() };
        if mpv::set_property_string(self.handle, "video-aspect-override", &value) < 0 {
            return Err(StatusT::error("setting mpv property 'video-aspect-override' failed"));
        }
        Ok(())
    }

    pub fn set_video_rotate(&mut self, degrees: i32) -> Result<(), StatusT> {
        self.ensure_initialized()?;
        validate_rotation(degrees)?;
        if mpv::set_property_int64(self.handle, "video-rotate", degrees as i64) < 0 {
            return Err(StatusT::error("setting mpv property 'video-rotate' failed"));
        }
        Ok(())
    }

    pub(super) fn run_command(&mut self, args: &[&str]) -> Result<(), StatusT> {
        if mpv::command(self.handle, args) < 0 {
            return Err(StatusT::error("mpv command failed"));
        }
        Ok(())
    }

    pub(super) fn set_string(&mut self, name: &str, value: &str) -> Result<(), StatusT> {
        if mpv::set_property_string(self.handle, name, value) < 0 {
            return Err(StatusT::error(
                format!("setting mpv property '{name}' failed"),
            ));
        }
        Ok(())
    }

    pub(super) fn set_double(&mut self, name: &str, value: f64) -> Result<(), StatusT> {
        if mpv::set_property_double(self.handle, name, value) < 0 {
            return Err(StatusT::error(
                format!("setting mpv property '{name}' failed"),
            ));
        }
        Ok(())
    }

    pub(super) fn set_int(&mut self, name: &str, value: i64) -> Result<(), StatusT> {
        if mpv::set_property_int64(self.handle, name, value) < 0 {
            return Err(StatusT::error(
                format!("setting mpv property '{name}' failed"),
            ));
        }
        Ok(())
    }

    pub(super) fn set_flag(&mut self, name: &str, value: bool) -> Result<(), StatusT> {
        if mpv::set_property_flag(self.handle, name, i32::from(value)) < 0 {
            return Err(StatusT::error(
                format!("setting mpv property '{name}' failed"),
            ));
        }
        Ok(())
    }
}
