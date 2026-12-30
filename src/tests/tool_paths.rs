//! Tests for `src/tool_paths.rs`.
use super::{command_for_in, resolve_tool};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn tool_name(tool: &str) -> String {
    if cfg!(windows) {
        format!("{tool}.exe")
    } else {
        tool.to_string()
    }
}

fn temp_app_dir() -> PathBuf {
    let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "vidcraft-tool-paths-{}-{}",
        std::process::id(),
        unique
    ));
    std::fs::create_dir_all(dir.join("ffmpeg")).expect("create temp app dir");
    dir
}

#[test]
fn prefers_the_bundled_subdirectory() {
    let app = temp_app_dir();
    let ffmpeg = tool_name("ffmpeg");
    let ffprobe = tool_name("ffprobe");
    std::fs::write(app.join("ffmpeg").join(&ffmpeg), b"bundled").unwrap();
    std::fs::write(app.join("ffmpeg").join(&ffprobe), b"bundled").unwrap();
    std::fs::write(app.join(&ffprobe), b"loose").unwrap();

    assert_eq!(
        resolve_tool("ffmpeg", &app),
        Some(app.join("ffmpeg").join(&ffmpeg))
    );
    assert_eq!(
        resolve_tool("ffprobe", &app),
        Some(app.join("ffmpeg").join(&ffprobe))
    );
    let _ = std::fs::remove_dir_all(app);
}

#[test]
fn falls_back_to_next_to_the_executable() {
    let app = temp_app_dir();
    let ffprobe = tool_name("ffprobe");
    std::fs::write(app.join(&ffprobe), b"loose").unwrap();

    assert_eq!(resolve_tool("ffprobe", &app), Some(app.join(&ffprobe)));
    let _ = std::fs::remove_dir_all(app);
}

#[test]
fn command_uses_the_resolved_path() {
    let app = temp_app_dir();
    let ffmpeg = tool_name("ffmpeg");
    std::fs::write(app.join("ffmpeg").join(&ffmpeg), b"bundled").unwrap();

    let cmd = command_for_in("ffmpeg", Some(&app));
    assert_eq!(
        cmd.get_program(),
        app.join("ffmpeg").join(&ffmpeg).as_os_str()
    );
    let _ = std::fs::remove_dir_all(app);
}

#[test]
fn command_falls_back_to_the_bare_name() {
    let app = temp_app_dir();
    let cmd = command_for_in("ffmpeg", Some(&app));
    assert_eq!(cmd.get_program(), std::ffi::OsStr::new("ffmpeg"));
    let _ = std::fs::remove_dir_all(app);
}

#[test]
fn returns_none_when_only_path_has_it() {
    let app = temp_app_dir();
    assert_eq!(resolve_tool("ffmpeg", &app), None);
    let _ = std::fs::remove_dir_all(app);
}
