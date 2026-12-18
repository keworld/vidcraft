//! Hand-written extern "C" bindings (mpv/client.h + render API decls).
//!
//! The full plumbing (property observation, event handling) lives in
//! event_loop.rs / mod.rs; the render API is declared for Phase 3
//! (player/renderer.rs). Phase 0 already had a minimal src/libmpv.rs that
//! this module replaces (Phase 1 moves the FFI here per the plan layout).

#![allow(dead_code)] // render API + low-level setters used by later phases

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::os::raw::c_double;

// mpv_event_id / mpv_end_file_reason / mpv_format are C enums (int-sized).
#[allow(non_camel_case_types)]
pub type mpv_event_id = i32;
#[allow(non_camel_case_types)]
pub type mpv_end_file_reason = i32;
#[allow(non_camel_case_types)]
pub type mpv_format = i32;

// Event ids (client.h).
pub const MPV_EVENT_NONE: mpv_event_id = 0;
pub const MPV_EVENT_END_FILE: mpv_event_id = 7;
pub const MPV_EVENT_FILE_LOADED: mpv_event_id = 8;
pub const MPV_EVENT_PLAYBACK_RESTART: mpv_event_id = 21;
pub const MPV_EVENT_PROPERTY_CHANGE: mpv_event_id = 22;

// End-file reasons (client.h).
pub const MPV_END_FILE_REASON_EOF: mpv_end_file_reason = 0;
pub const MPV_END_FILE_REASON_STOP: mpv_end_file_reason = 2;
pub const MPV_END_FILE_REASON_QUIT: mpv_end_file_reason = 3;
pub const MPV_END_FILE_REASON_ERROR: mpv_end_file_reason = 4;

// Property formats (client.h).
pub const MPV_FORMAT_NONE: mpv_format = 0;
pub const MPV_FORMAT_STRING: mpv_format = 1;
pub const MPV_FORMAT_FLAG: mpv_format = 3;
pub const MPV_FORMAT_INT64: mpv_format = 4;
pub const MPV_FORMAT_DOUBLE: mpv_format = 5;
pub const MPV_FORMAT_NODE_ARRAY: mpv_format = 7;
pub const MPV_FORMAT_NODE_MAP: mpv_format = 8;
pub const MPV_FORMAT_BYTE_ARRAY: mpv_format = 9;

/// `mpv_node` (client.h): a tagged union used by commands with structured
/// arguments/results (e.g. `screenshot-raw`).
#[repr(C)]
pub struct mpv_node {
    pub u: mpv_node_union,
    pub format: mpv_format,
}

#[repr(C)]
pub union mpv_node_union {
    pub string: *mut c_char,
    pub flag: c_int,
    pub int64: i64,
    pub double_: f64,
    pub list: *mut mpv_node_list,
    pub ba: *mut mpv_byte_array,
}

#[repr(C)]
pub struct mpv_node_list {
    pub num: c_int,
    pub values: *mut mpv_node,
    pub keys: *mut *mut c_char,
}

#[repr(C)]
pub struct mpv_byte_array {
    pub data: *mut u8,
    pub size: usize,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct mpv_event {
    pub event_id: mpv_event_id,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct mpv_event_end_file {
    pub reason: mpv_end_file_reason,
    pub error: c_int,
    pub playlist_entry_id: i64,
    pub playlist_insert_id: i64,
    pub playlist_insert_num_entries: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct mpv_event_property {
    pub name: *const c_char,
    pub format: mpv_format,
    pub data: *mut c_void,
}

#[link(name = "mpv")]
extern "C" {
    pub fn mpv_create() -> *mut c_void;
    pub fn mpv_destroy(mpv_handle: *mut c_void);
    pub fn mpv_initialize(mpv_handle: *mut c_void) -> c_int;
    pub fn mpv_terminate_destroy(mpv_handle: *mut c_void);
    pub fn mpv_set_option_string(
        mpv_handle: *mut c_void,
        name: *const c_char,
        value: *const c_char,
    ) -> c_int;
    pub fn mpv_command(mpv_handle: *mut c_void, args: *const *const c_char) -> c_int;
    pub fn mpv_command_node(mpv_handle: *mut c_void, args: *mut mpv_node, result: *mut mpv_node) -> c_int;
    pub fn mpv_free_node_contents(node: *mut mpv_node);
    pub fn mpv_set_property(
        mpv_handle: *mut c_void,
        name: *const c_char,
        format: mpv_format,
        data: *mut c_void,
    ) -> c_int;
    pub fn mpv_set_property_string(
        mpv_handle: *mut c_void,
        name: *const c_char,
        data: *const c_char,
    ) -> c_int;
    pub fn mpv_get_property(
        mpv_handle: *mut c_void,
        name: *const c_char,
        format: mpv_format,
        data: *mut c_void,
    ) -> c_int;
    pub fn mpv_get_property_string(mpv_handle: *mut c_void, name: *const c_char) -> *mut c_char;
    pub fn mpv_observe_property(
        mpv_handle: *mut c_void,
        reply_userdata: u64,
        name: *const c_char,
        format: mpv_format,
    ) -> c_int;
    pub fn mpv_request_event(mpv_handle: *mut c_void, event: mpv_event_id, enable: c_int) -> c_int;
    pub fn mpv_wait_event(mpv_handle: *mut c_void, timeout: c_double) -> *mut mpv_event;
    pub fn mpv_set_wakeup_callback(
        mpv_handle: *mut c_void,
        callback: Option<extern "C" fn(*mut c_void)>,
        data: *mut c_void,
    );
    pub fn mpv_free(data: *mut c_void);
    pub fn mpv_error_string(error: c_int) -> *const c_char;

    // Render API (render.h); used by player/renderer.rs in Phase 3.
    pub fn mpv_render_context_create(res: *mut *mut c_void, mpv: *mut c_void, params: *mut c_void) -> c_int;
    pub fn mpv_render_context_render(ctx: *mut c_void, params: *mut c_void) -> c_int;
    pub fn mpv_render_context_update(ctx: *mut c_void) -> u64;
    pub fn mpv_render_context_free(ctx: *mut c_void);
    pub fn mpv_render_context_set_update_callback(ctx: *mut c_void, callback: Option<extern "C" fn(*mut c_void)>, data: *mut c_void);
}

fn cstr(s: &str) -> CString {
    CString::new(s).expect("nul byte in string")
}

// ----- lifecycle ---------------------------------------------------------

pub fn create() -> *mut c_void {
    unsafe { mpv_create() }
}

pub fn destroy(handle: *mut c_void) {
    unsafe { mpv_destroy(handle) };
}

pub fn initialize(handle: *mut c_void) -> c_int {
    unsafe { mpv_initialize(handle) }
}

pub fn terminate_destroy(handle: *mut c_void) {
    unsafe { mpv_terminate_destroy(handle) };
}

// ----- options / commands -------------------------------------------------

pub fn set_option_string(handle: *mut c_void, name: &str, value: &str) -> c_int {
    let name = cstr(name);
    let value = cstr(value);
    unsafe {
        mpv_set_option_string(handle, name.as_ptr(), value.as_ptr())
    }
}

pub fn command(handle: *mut c_void, args: &[&str]) -> c_int {
    let cstrings: Vec<CString> = args.iter().map(|s| cstr(s)).collect();
    // mpv_command takes a NULL-terminated argv array (client.h). Without
    // the terminator libmpv reads past the buffer -> intermittent SIGSEGV.
    let mut ptrs: Vec<*const c_char> = cstrings.iter().map(|s| s.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    unsafe { mpv_command(handle, ptrs.as_ptr()) }
}

// ----- properties ---------------------------------------------------------

pub fn set_property_double(handle: *mut c_void, name: &str, value: f64) -> c_int {
    let name = cstr(name);
    let mut data: f64 = value;
    unsafe {
        mpv_set_property(
            handle,
            name.as_ptr(),
            MPV_FORMAT_DOUBLE,
            std::ptr::addr_of_mut!(data) as *mut c_void,
        )
    }
}

pub fn set_property_flag(handle: *mut c_void, name: &str, flag: i32) -> c_int {
    let name = cstr(name);
    let mut data: i32 = flag;
    unsafe {
        mpv_set_property(
            handle,
            name.as_ptr(),
            MPV_FORMAT_FLAG,
            std::ptr::addr_of_mut!(data) as *mut c_void,
        )
    }
}

pub fn set_property_string(handle: *mut c_void, name: &str, value: &str) -> c_int {
    let name = cstr(name);
    let value = cstr(value);
    unsafe { mpv_set_property_string(handle, name.as_ptr(), value.as_ptr()) }
}

pub fn get_property_double(handle: *mut c_void, name: &str, out: &mut f64) -> c_int {
    let name = cstr(name);
    let mut data: f64 = 0.0;
    let result = unsafe {
        mpv_get_property(
            handle,
            name.as_ptr(),
            MPV_FORMAT_DOUBLE,
            std::ptr::addr_of_mut!(data) as *mut c_void,
        )
    };
    if result >= 0 {
        *out = data;
    }
    result
}

pub fn get_property_flag(handle: *mut c_void, name: &str, out: &mut i32) -> c_int {
    let name = cstr(name);
    let mut data: i32 = 0;
    let result = unsafe {
        mpv_get_property(
            handle,
            name.as_ptr(),
            MPV_FORMAT_FLAG,
            std::ptr::addr_of_mut!(data) as *mut c_void,
        )
    };
    if result >= 0 {
        *out = data;
    }
    result
}

pub fn get_property_int64(handle: *mut c_void, name: &str, out: &mut i64) -> c_int {
    let name = cstr(name);
    let mut data: i64 = 0;
    let result = unsafe {
        mpv_get_property(
            handle,
            name.as_ptr(),
            MPV_FORMAT_INT64,
            std::ptr::addr_of_mut!(data) as *mut c_void,
        )
    };
    if result >= 0 {
        *out = data;
    }
    result
}

pub fn get_property_string(handle: *mut c_void, name: &str) -> Option<String> {
    let name = cstr(name);
    let ptr = unsafe { mpv_get_property_string(handle, name.as_ptr()) };
    if ptr.is_null() {
        return None;
    }
    let value = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
    unsafe { mpv_free(ptr as *mut c_void) };
    Some(value)
}

// ----- observation / events ----------------------------------------------

pub fn observe_property(
    handle: *mut c_void,
    reply_userdata: u64,
    name: &str,
    format: mpv_format,
) -> c_int {
    let name = cstr(name);
    unsafe { mpv_observe_property(handle, reply_userdata, name.as_ptr(), format) }
}

pub fn request_event(handle: *mut c_void, event: mpv_event_id, enable: c_int) -> c_int {
    unsafe { mpv_request_event(handle, event, enable) }
}

pub fn wait_event(handle: *mut c_void, timeout: c_double) -> Option<mpv_event> {
    let ev = unsafe { mpv_wait_event(handle, timeout) };
    if ev.is_null() {
        return None;
    }
    let ev = unsafe { std::ptr::read(ev) };
    if ev.event_id == MPV_EVENT_NONE {
        return None;
    }
    Some(ev)
}

pub fn set_wakeup_callback(
    handle: *mut c_void,
    callback: Option<extern "C" fn(*mut c_void)>,
) {
    unsafe { mpv_set_wakeup_callback(handle, callback, std::ptr::null_mut()) };
}

pub fn free(data: *mut c_void) {
    unsafe { mpv_free(data) };
}

pub fn error_string(error: c_int) -> Option<String> {
    let ptr = unsafe { mpv_error_string(error) };
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned())
}

pub fn set_property_int64(handle: *mut c_void, name: &str, value: i64) -> c_int {
    let name = cstr(name);
    let mut data: i64 = value;
    unsafe {
        mpv_set_property(
            handle,
            name.as_ptr(),
            MPV_FORMAT_INT64,
            std::ptr::addr_of_mut!(data) as *mut c_void,
        )
    }
}

// ----- structured command results ------------------------------------------

/// Owned copy of an `mpv_node` tree; the C memory is freed right after.
#[derive(Debug, Clone, PartialEq)]
pub enum NodeValue {
    None,
    String(String),
    Flag(bool),
    Int(i64),
    Double(f64),
    Array(Vec<NodeValue>),
    Map(Vec<(String, NodeValue)>),
    Bytes(Vec<u8>),
}

impl NodeValue {
    /// Map entry by key (None for other node kinds).
    pub fn get(&self, key: &str) -> Option<&NodeValue> {
        match self {
            Self::Map(entries) => entries
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(value) => Some(value),
            _ => None,
        }
    }
}

/// Copy an mpv node into Rust-owned data (bounded depth; unknown kinds are
/// dropped). The caller keeps the C node alive until this returns.
fn node_to_owned(node: &mpv_node, depth: usize) -> NodeValue {
    if depth > 8 {
        return NodeValue::None;
    }
    match node.format {
        MPV_FORMAT_STRING => {
            let ptr = unsafe { node.u.string };
            if ptr.is_null() {
                NodeValue::None
            } else {
                NodeValue::String(unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned())
            }
        }
        MPV_FORMAT_FLAG => NodeValue::Flag(unsafe { node.u.flag } != 0),
        MPV_FORMAT_INT64 => NodeValue::Int(unsafe { node.u.int64 }),
        MPV_FORMAT_DOUBLE => NodeValue::Double(unsafe { node.u.double_ }),
        MPV_FORMAT_NODE_ARRAY => {
            let list = unsafe { node.u.list };
            if list.is_null() {
                return NodeValue::Array(Vec::new());
            }
            let list = unsafe { &*list };
            let count = list.num.max(0) as usize;
            let mut values = Vec::with_capacity(count);
            for index in 0..count {
                values.push(node_to_owned(unsafe { &*list.values.add(index) }, depth + 1));
            }
            NodeValue::Array(values)
        }
        MPV_FORMAT_NODE_MAP => {
            let list = unsafe { node.u.list };
            if list.is_null() {
                return NodeValue::Map(Vec::new());
            }
            let list = unsafe { &*list };
            let count = list.num.max(0) as usize;
            let mut entries = Vec::with_capacity(count);
            for index in 0..count {
                let key = unsafe { *list.keys.add(index) };
                if key.is_null() {
                    continue;
                }
                let key = unsafe { CStr::from_ptr(key) }.to_string_lossy().into_owned();
                entries.push((key, node_to_owned(unsafe { &*list.values.add(index) }, depth + 1)));
            }
            NodeValue::Map(entries)
        }
        MPV_FORMAT_BYTE_ARRAY => {
            let bytes = unsafe { node.u.ba };
            if bytes.is_null() {
                return NodeValue::Bytes(Vec::new());
            }
            let bytes = unsafe { &*bytes };
            if bytes.data.is_null() || bytes.size == 0 {
                NodeValue::Bytes(Vec::new())
            } else {
                NodeValue::Bytes(unsafe { std::slice::from_raw_parts(bytes.data, bytes.size) }.to_vec())
            }
        }
        _ => NodeValue::None,
    }
}

/// Run an mpv command whose result is a node (e.g. `screenshot-raw`) and
/// return it as owned data. Returns None on command error.
pub fn command_node(handle: *mut c_void, args: &[&str]) -> Option<NodeValue> {
    let cstrings: Vec<CString> = args.iter().map(|arg| cstr(arg)).collect();
    let mut values: Vec<mpv_node> = cstrings
        .iter()
        .map(|arg| mpv_node {
            u: mpv_node_union {
                string: arg.as_ptr() as *mut c_char,
            },
            format: MPV_FORMAT_STRING,
        })
        .collect();
    let mut list = mpv_node_list {
        num: values.len() as c_int,
        values: values.as_mut_ptr(),
        keys: std::ptr::null_mut(),
    };
    let mut args_node = mpv_node {
        u: mpv_node_union { list: &mut list },
        format: MPV_FORMAT_NODE_ARRAY,
    };
    let mut result = mpv_node {
        u: mpv_node_union { int64: 0 },
        format: MPV_FORMAT_NONE,
    };
    let rc = unsafe { mpv_command_node(handle, &mut args_node, &mut result) };
    if rc < 0 {
        return None;
    }
    let owned = node_to_owned(&result, 0);
    unsafe { mpv_free_node_contents(&mut result) };
    Some(owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_value_accessors() {
        let value = NodeValue::Map(vec![
            ("w".to_string(), NodeValue::Int(1920)),
            ("format".to_string(), NodeValue::String("bgra".to_string())),
        ]);
        assert_eq!(value.get("w").and_then(NodeValue::as_int), Some(1920));
        assert_eq!(value.get("format").and_then(NodeValue::as_str), Some("bgra"));
        assert_eq!(value.get("missing"), None);
        assert_eq!(NodeValue::Bytes(vec![1, 2]).as_bytes(), Some(&[1u8, 2][..]));
        assert_eq!(NodeValue::None.as_int(), None);
    }
}

// ----- render API structs/constants (render.h / render_gl.h) ---------------

#[allow(non_camel_case_types)]
pub type mpv_render_param_type = c_int;

pub const MPV_RENDER_PARAM_API_TYPE: mpv_render_param_type = 1;
pub const MPV_RENDER_PARAM_OPENGL_INIT_PARAMS: mpv_render_param_type = 2;
pub const MPV_RENDER_PARAM_OPENGL_FBO: mpv_render_param_type = 3;
pub const MPV_RENDER_PARAM_FLIP_Y: mpv_render_param_type = 4;
/// int*: 0 disables the blocking wait for the frame's target time.
pub const MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME: mpv_render_param_type = 12;
/// `mpv_render_context_update` flag: a new video frame is ready (render.h).
pub const MPV_RENDER_UPDATE_FRAME: u64 = 1;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct mpv_render_param {
    pub param_type: mpv_render_param_type,
    pub data: *mut c_void,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct mpv_opengl_fbo {
    pub fbo: c_int,
    pub w: c_int,
    pub h: c_int,
}
