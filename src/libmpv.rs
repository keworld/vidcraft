//! Minimal libmpv FFI (Phase 0).
//!
//! Only the startup check is provided here: create the handle, initialize
//! the player, keep the handle alive. The full binding set (options,
//! properties, commands, render API) moves to `player/mpv.rs` in Phase 1.

// Phase 0 only wires the startup check; `handle` (Phase 1 consumption)
// and `mpv_terminate_destroy` (Phase 1 cleanup) are not reachable yet.
#![allow(dead_code)]

use std::ffi::c_void;
use std::os::raw::{c_char, c_int};
use std::sync::atomic::{AtomicPtr, Ordering};

#[link(name = "mpv")]
extern "C" {
    fn mpv_create() -> *mut c_void;
    fn mpv_initialize(mpv_handle: *mut c_void) -> c_int;
    fn mpv_destroy(mpv_handle: *mut c_void);
    fn mpv_terminate_destroy(mpv_handle: *mut c_void);
}

extern "C" {
    fn setlocale(category: c_int, locale: *const c_char) -> *mut c_char;
}

/// LC_NUMERIC category value (glibc).
const LC_NUMERIC: c_int = 1;

static MPV_HANDLE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// The global mpv handle (set by [`init`]); null when not initialized.
pub fn handle() -> *mut c_void {
    MPV_HANDLE.load(Ordering::SeqCst)
}

/// Create the mpv handle and initialize the player.
///
/// `setlocale(LC_NUMERIC, "C")` must run before `mpv_create()` (see
/// `client.h`). On success the handle is stored for later use.
pub fn init() -> Result<(), String> {
    // Qt may have changed the numeric locale; restore the C locale first.
    unsafe {
        setlocale(LC_NUMERIC, c"C".as_ptr());
    }
    let handle = unsafe { mpv_create() };
    if handle.is_null() {
        return Err("mpv_create returned a null handle".to_string());
    }
    let status = unsafe { mpv_initialize(handle) };
    if status != 0 {
        unsafe { mpv_destroy(handle); }
        return Err(format!("mpv_initialize failed with status {status}"));
    }
    MPV_HANDLE.store(handle, Ordering::SeqCst);
    Ok(())
}
