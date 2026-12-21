//! Tests for `src/player/types`.
use super::*;

#[test]
fn status_carries_its_message() {
    assert_eq!(Status::error("x").message(), "x");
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
