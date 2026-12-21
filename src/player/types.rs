//! Domain types and validation (port of pv::Status, pv::PlayerTypes).
//!
//! Pure logic, no Qt, no libmpv, stdlib only — unit-testable headless.

/// Status (port of pv::Status): a message for errors and results.
#[derive(Debug, Clone)]
pub struct Status {
    message: String,
}

impl Status {
    /// Error status with a message.
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

/// PlaybackState (port of pv::PlaybackState).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    Idle,
    Playing,
    Paused,
    Stopped,
}


/// EndReason (port of pv::EndReason).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    Eof,
    Stop,
    Quit,
    Error,
    Unknown,
}


fn invalid(message: &str) -> Status {
    Status::error(message)
}

/// volume must be between 0 and 100.
pub fn validate_volume(volume: i32) -> Result<(), Status> {
    if !(0..=100).contains(&volume) {
        return Err(invalid("volume must be between 0 and 100"));
    }
    Ok(())
}

/// playback speed must be finite and positive.
pub fn validate_speed(speed: f64) -> Result<(), Status> {
    if !speed.is_finite() || speed <= 0.0 {
        return Err(invalid("playback speed must be finite and positive"));
    }
    Ok(())
}

/// absolute seek time must be finite and non-negative.
pub fn validate_seek_absolute(seconds: f64) -> Result<(), Status> {
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(invalid(
            "absolute seek time must be finite and non-negative",
        ));
    }
    Ok(())
}

/// relative seek time must be finite.
pub fn validate_seek_relative(seconds: f64) -> Result<(), Status> {
    if !seconds.is_finite() {
        return Err(invalid("relative seek time must be finite"));
    }
    Ok(())
}

/// A-B loop requires finite positions with 0 <= A < B.
pub fn validate_ab_loop(a: f64, b: f64) -> Result<(), Status> {
    if !a.is_finite() || !b.is_finite() || a < 0.0 || b <= a {
        return Err(invalid(
            "A-B loop requires finite positions with 0 <= A < B",
        ));
    }
    Ok(())
}

/// video zoom must be finite and positive.
pub fn validate_zoom(zoom: f64) -> Result<(), Status> {
    if !zoom.is_finite() || zoom <= 0.0 {
        return Err(invalid("video zoom must be finite and positive"));
    }
    Ok(())
}

/// video pan must be finite and within [-1, 1].
pub fn validate_pan(x: f64, y: f64) -> Result<(), Status> {
    if !x.is_finite() || !y.is_finite() || x < -1.0 || x > 1.0 || y < -1.0 || y > 1.0
    {
        return Err(invalid("video pan must be finite and within [-1, 1]"));
    }
    Ok(())
}

/// aspect ratio is empty.
pub fn validate_aspect(aspect: &str) -> Result<(), Status> {
    if aspect.is_empty() {
        return Err(invalid("aspect ratio is empty"));
    }
    Ok(())
}

/// video rotation must be within [0, 359].
pub fn validate_rotation(degrees: i32) -> Result<(), Status> {
    if !(0..=359).contains(&degrees) {
        return Err(invalid("video rotation must be within [0, 359]"));
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/player/types.rs"]
mod tests;
