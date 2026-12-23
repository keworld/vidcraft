//! Tests for `src/player/events.rs`.
use super::*;
use std::ffi::CString;

fn property(format: mpv::mpv_format, data: *mut std::ffi::c_void) -> mpv::mpv_event_property {
    mpv::mpv_event_property {
        name: std::ptr::null(),
        format,
        data,
    }
}

#[test]
fn flag_values_are_read_from_the_payload() {
    let mut set: i32 = 1;
    let event = property(mpv::MPV_FORMAT_FLAG, std::ptr::addr_of_mut!(set).cast());
    assert_eq!(flag_value(&event), Some(1));
    let mut cleared: i32 = 0;
    let event = property(mpv::MPV_FORMAT_FLAG, std::ptr::addr_of_mut!(cleared).cast());
    assert_eq!(flag_value(&event), Some(0));
}

#[test]
fn double_values_are_read_from_the_payload() {
    let mut value: f64 = 12.5;
    let event = property(mpv::MPV_FORMAT_DOUBLE, std::ptr::addr_of_mut!(value).cast());
    assert_eq!(double_value(&event), Some(12.5));
}

#[test]
fn string_values_are_copied_from_the_payload() {
    let text = CString::new("Bài hát").unwrap();
    let mut pointer = text.as_ptr();
    let event = property(
        mpv::MPV_FORMAT_STRING,
        std::ptr::addr_of_mut!(pointer).cast(),
    );
    assert_eq!(string_value(&event).as_deref(), Some("Bài hát"));
}

#[test]
fn a_missing_or_mismatched_value_is_none() {
    // Unavailable property: null data whatever the format.
    let event = property(mpv::MPV_FORMAT_INT64, std::ptr::null_mut());
    assert_eq!(flag_value(&event), None);
    assert_eq!(double_value(&event), None);
    assert_eq!(string_value(&event), None);
    // A format that does not match the accessor.
    let mut flag: i32 = 1;
    let event = property(mpv::MPV_FORMAT_FLAG, std::ptr::addr_of_mut!(flag).cast());
    assert_eq!(double_value(&event), None);
    assert_eq!(string_value(&event), None);
    // A null string pointer.
    let mut pointer: *const std::os::raw::c_char = std::ptr::null();
    let event = property(
        mpv::MPV_FORMAT_STRING,
        std::ptr::addr_of_mut!(pointer).cast(),
    );
    assert_eq!(string_value(&event), None);
}
