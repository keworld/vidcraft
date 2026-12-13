//! Domain types and validation (port of pv::Status, pv::PlayerTypes).
//!
//! Pure logic, no Qt, no libmpv, stdlib only — unit-testable headless.

/// Status code (port of pv::Status::Code).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusCode {
    Ok = 0,
    Invalid = 1,
    NotFound = 2,
    Io = 3,
    Init = 4,
    NotSupported = 5,
    Internal = 6,
    Cancelled = 7,
}

/// Status (port of pv::Status): lightweight error/result code + message.
#[derive(Debug, Clone)]
pub struct Status {
    code: StatusCode,
    message: String,
}

impl Status {
    /// Successful status.
    pub fn ok() -> Self {
        Self {
            code: StatusCode::Ok,
            message: String::new(),
        }
    }

    /// Error status with a message.
    pub fn error(code: StatusCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn is_ok(&self) -> bool {
        self.code == StatusCode::Ok
    }

    pub fn code(&self) -> StatusCode {
        self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

/// PlayerError is an alias of Status (port of the backend Status contract).
pub type PlayerError = Status;

/// PlaybackState (port of pv::PlaybackState).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    Idle,
    Playing,
    Paused,
    Stopped,
}

impl PlaybackState {
    pub fn as_str(&self) -> &'static str {
        match self {
            PlaybackState::Idle => "Idle",
            PlaybackState::Playing => "Playing",
            PlaybackState::Paused => "Paused",
            PlaybackState::Stopped => "Stopped",
        }
    }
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

impl EndReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            EndReason::Eof => "Eof",
            EndReason::Stop => "Stop",
            EndReason::Quit => "Quit",
            EndReason::Error => "Error",
            EndReason::Unknown => "Unknown",
        }
    }
}

/// LoopMode (port of pv::LoopMode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopMode {
    Off,
    One,
    All,
}

impl LoopMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            LoopMode::Off => "Off",
            LoopMode::One => "One",
            LoopMode::All => "All",
        }
    }
}

/// Minimal track info exposed by the backend (port of pv::TrackInfo).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackInfo {
    pub id: i64,
    pub kind: String,
    pub codec: String,
    pub width: i32,
    pub height: i32,
    pub fps: f64,
    pub is_default: bool,
    pub is_active: bool,
}

fn invalid(message: &str) -> Status {
    Status::error(StatusCode::Invalid, message)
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
mod tests {
    use super::*;

    #[test]
    fn status_codes_match_source() {
        assert!(Status::ok().is_ok());
        assert_eq!(
            Status::error(StatusCode::Invalid, "x").code(),
            StatusCode::Invalid
        );
        assert_eq!(Status::error(StatusCode::Invalid, "x").message(), "x");
    }

    #[test]
    fn player_error_alias() {
        let err: PlayerError = Status::error(StatusCode::Init, "no");
        assert!(!err.is_ok());
    }

    #[test]
    fn volume_validation() {
        assert!(validate_volume(0).is_ok());
        assert!(validate_volume(100).is_ok());
        assert!(validate_volume(-1).is_err());
        assert!(validate_volume(101).is_err());
        assert_eq!(
            validate_volume(101).unwrap_err().message(),
            "volume must be between 0 and 100"
        );
    }

    #[test]
    fn speed_validation() {
        assert!(validate_speed(1.0).is_ok());
        assert!(validate_speed(0.0).is_err());
        assert!(validate_speed(-2.0).is_err());
        assert!(validate_speed(f64::NAN).is_err());
    }

    #[test]
    fn seek_validation() {
        assert!(validate_seek_absolute(0.0).is_ok());
        assert!(validate_seek_absolute(1.5).is_ok());
        assert!(validate_seek_absolute(-0.1).is_err());
        assert!(validate_seek_absolute(f64::INFINITY).is_err());
        assert!(validate_seek_relative(0.5).is_ok());
        assert!(validate_seek_relative(f64::NAN).is_err());
    }

    #[test]
    fn ab_loop_validation() {
        assert!(validate_ab_loop(0.0, 10.0).is_ok());
        assert!(validate_ab_loop(1.0, 1.0).is_err());
        assert!(validate_ab_loop(5.0, 1.0).is_err());
        assert!(validate_ab_loop(-1.0, 5.0).is_err());
    }

    #[test]
    fn zoom_pan_aspect_rotation_validation() {
        assert!(validate_zoom(1.0).is_ok());
        assert!(validate_zoom(0.0).is_err());
        assert!(validate_zoom(f64::NAN).is_err());
        assert!(validate_pan(-1.0, 1.0).is_ok());
        assert!(validate_pan(1.5, 0.0).is_err());
        assert!(validate_aspect("16:9").is_ok());
        assert!(validate_aspect("").is_err());
        assert!(validate_rotation(0).is_ok());
        assert!(validate_rotation(359).is_ok());
        assert!(validate_rotation(360).is_err());
    }
}
