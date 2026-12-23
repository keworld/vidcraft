//! Chapter list decoding from the asynchronous mpv node reply.
//!
//! `chapter-list` is requested with `mpv_get_property_async`: while mpv
//! loads a file it holds the core lock, and a synchronous property read
//! blocked the UI thread for ~195 ms. The reply is an MPV_FORMAT_NODE array
//! of maps with `time` (double) and `title` (string).

use std::ffi::CStr;

use super::core::Chapter;
use super::mpv;

/// Marker in the low 32 bits of the async chapter reply id (observed
/// properties use small sequential ids).
pub const CHAPTER_MARKER: u64 = 0xC0DE;
/// Upper bound on decoded chapters (a corrupt file cannot grow the list).
pub const MAX_CHAPTERS: usize = 2000;

/// Reply userdata for a chapter request of `generation`: files can switch
/// before the reply lands, and a stale reply must not win.
pub fn chapter_request_id(generation: u64) -> u64 {
    (generation << 32) | CHAPTER_MARKER
}

/// Generation encoded in a reply id, if it is a chapter reply.
pub fn chapter_reply_generation(reply: u64) -> Option<u64> {
    ((reply & 0xFFFF_FFFF) == CHAPTER_MARKER).then_some(reply >> 32)
}

/// Chapters of an MPV_FORMAT_NODE reply. Read-only: the caller frees the
/// node contents after this returns.
pub fn chapters_from_node(node: &mpv::mpv_node) -> Vec<Chapter> {
    if node.format != mpv::MPV_FORMAT_NODE_ARRAY {
        return Vec::new();
    }
    let Some(list) = (unsafe { node.u.list.as_ref() }) else {
        return Vec::new();
    };
    let count = list.num.max(0) as usize;
    if list.values.is_null() {
        return Vec::new();
    }
    let values = unsafe { std::slice::from_raw_parts(list.values, count) };
    values
        .iter()
        .take(MAX_CHAPTERS)
        .filter_map(chapter_from_map)
        .collect()
}

/// One entry of the chapter array: a map with `time` and `title`.
fn chapter_from_map(node: &mpv::mpv_node) -> Option<Chapter> {
    if node.format != mpv::MPV_FORMAT_NODE_MAP {
        return None;
    }
    let list = unsafe { node.u.list.as_ref() }?;
    let count = list.num.max(0) as usize;
    if list.values.is_null() || list.keys.is_null() {
        return None;
    }
    let values = unsafe { std::slice::from_raw_parts(list.values, count) };
    let keys = unsafe { std::slice::from_raw_parts(list.keys, count) };
    let mut time = None;
    let mut title = String::new();
    for (key, value) in keys.iter().zip(values) {
        if key.is_null() {
            continue;
        }
        let key = unsafe { CStr::from_ptr(*key) }.to_string_lossy();
        match key.as_ref() {
            "time" if value.format == mpv::MPV_FORMAT_DOUBLE => {
                time = Some(unsafe { value.u.double_ });
            }
            "title" if value.format == mpv::MPV_FORMAT_STRING => {
                let text = unsafe { value.u.string };
                if !text.is_null() {
                    title = unsafe { CStr::from_ptr(text) }
                        .to_string_lossy()
                        .into_owned();
                }
            }
            _ => {}
        }
    }
    let time = time.filter(|time| time.is_finite())?;
    Some(Chapter {
        time: time.max(0.0),
        title,
    })
}

#[cfg(test)]
#[path = "../tests/player/chapters.rs"]
mod tests;
