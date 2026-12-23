//! Tests for `src/player/chapters.rs`.
use super::*;
use std::ffi::CString;

/// Build a chapter-list node from (time, title) pairs; a `None` field is
/// left out of the map. The backing memory is leaked on purpose: the test
/// process ends right after.
fn chapter_list_node(entries: &[(Option<f64>, Option<&str>)]) -> mpv::mpv_node {
    let mut array_values: Vec<mpv::mpv_node> = Vec::new();
    for (time, title) in entries {
        let mut keys = Vec::new();
        let mut values = Vec::new();
        if let Some(time) = time {
            keys.push(CString::new("time").unwrap());
            values.push(mpv::mpv_node {
                u: mpv::mpv_node_union { double_: *time },
                format: mpv::MPV_FORMAT_DOUBLE,
            });
        }
        if let Some(title) = title {
            keys.push(CString::new("title").unwrap());
            values.push(mpv::mpv_node {
                u: mpv::mpv_node_union {
                    string: CString::new(*title).unwrap().into_raw(),
                },
                format: mpv::MPV_FORMAT_STRING,
            });
        }
        let mut key_ptrs: Vec<*mut std::os::raw::c_char> = keys
            .iter_mut()
            .map(|key| key.as_ptr() as *mut std::os::raw::c_char)
            .collect();
        let list = Box::new(mpv::mpv_node_list {
            num: values.len() as i32,
            values: values.as_mut_ptr(),
            keys: key_ptrs.as_mut_ptr(),
        });
        std::mem::forget(keys);
        std::mem::forget(key_ptrs);
        std::mem::forget(values);
        let list = Box::leak(list);
        array_values.push(mpv::mpv_node {
            u: mpv::mpv_node_union { list },
            format: mpv::MPV_FORMAT_NODE_MAP,
        });
    }
    let list = Box::leak(Box::new(mpv::mpv_node_list {
        num: array_values.len() as i32,
        values: array_values.as_mut_ptr(),
        keys: std::ptr::null_mut(),
    }));
    std::mem::forget(array_values);
    mpv::mpv_node {
        u: mpv::mpv_node_union { list },
        format: mpv::MPV_FORMAT_NODE_ARRAY,
    }
}

#[test]
fn chapters_are_decoded_from_the_node_reply() {
    let node = chapter_list_node(&[(Some(0.0), Some("Intro")), (Some(61.5), Some("Verse"))]);
    let chapters = chapters_from_node(&node);
    assert_eq!(chapters.len(), 2);
    assert_eq!(chapters[0].time, 0.0);
    assert_eq!(chapters[0].title, "Intro");
    assert_eq!(chapters[1].time, 61.5);
    assert_eq!(chapters[1].title, "Verse");
}

#[test]
fn a_missing_title_is_empty_and_a_missing_time_is_skipped() {
    let node = chapter_list_node(&[(Some(3.0), None)]);
    let chapters = chapters_from_node(&node);
    assert_eq!(chapters.len(), 1);
    assert_eq!(chapters[0].time, 3.0);
    assert_eq!(chapters[0].title, "");

    // A map without `time` is not a chapter.
    let node = chapter_list_node(&[(None, Some("no time"))]);
    assert!(chapters_from_node(&node).is_empty());
}

#[test]
fn wrong_formats_and_null_lists_are_empty() {
    let node = mpv::mpv_node {
        u: mpv::mpv_node_union { int64: 1 },
        format: mpv::MPV_FORMAT_INT64,
    };
    assert!(chapters_from_node(&node).is_empty());
    let node = mpv::mpv_node {
        u: mpv::mpv_node_union {
            list: std::ptr::null_mut(),
        },
        format: mpv::MPV_FORMAT_NODE_ARRAY,
    };
    assert!(chapters_from_node(&node).is_empty());
    // A non-map entry is skipped.
    let mut values = [mpv::mpv_node {
        u: mpv::mpv_node_union { int64: 5 },
        format: mpv::MPV_FORMAT_INT64,
    }];
    let mut list = mpv::mpv_node_list {
        num: 1,
        values: values.as_mut_ptr(),
        keys: std::ptr::null_mut(),
    };
    let node = mpv::mpv_node {
        u: mpv::mpv_node_union { list: &mut list },
        format: mpv::MPV_FORMAT_NODE_ARRAY,
    };
    assert!(chapters_from_node(&node).is_empty());
}

#[test]
fn request_ids_round_trip_with_the_generation() {
    for generation in [0u64, 1, 7, 12345] {
        let reply = chapter_request_id(generation);
        assert_eq!(chapter_reply_generation(reply), Some(generation));
    }
    // Ordinary property userdata is not a chapter reply.
    assert_eq!(chapter_reply_generation(3), None);
    assert_eq!(chapter_reply_generation(0), None);
}
