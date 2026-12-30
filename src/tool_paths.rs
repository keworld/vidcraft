//! Resolution of the external media tools (`ffmpeg`, `ffprobe`).
//!
//! The Windows installer ships both binaries in `<app>\ffmpeg\`, so a normal
//! install needs no `PATH` entry. Lookup order, first hit wins:
//! 1. `<app>\ffmpeg\<tool>` (and `.exe` suffix on Windows),
//! 2. `<app>\<tool>`,
//! 3. `PATH` (bare tool name, left to `Command`).
//!
//! Nothing is hardcoded to a build directory: the app directory is the running
//! executable's directory, so the same code works for `cargo run` and for the
//! installed build.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Directory, relative to the app directory, holding the bundled tools.
const BUNDLED_DIR: &str = "ffmpeg";

/// Executable names for `tool`, most specific first (Windows needs `.exe`).
fn candidate_names(tool: &str) -> Vec<String> {
    if cfg!(windows) {
        vec![format!("{tool}.exe"), tool.to_string()]
    } else {
        vec![tool.to_string()]
    }
}

/// Finds `tool` in the app directory (bundled subdirectory first, then next to
/// the executable). Returns `None` when it is only available through `PATH`.
fn resolve_tool(tool: &str, app_dir: &Path) -> Option<PathBuf> {
    let names = candidate_names(tool);
    let bundled = app_dir.join(BUNDLED_DIR);
    for dir in [bundled.as_path(), app_dir] {
        for name in &names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn command_for(tool: &str) -> Command {
    let app_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    command_for_in(tool, app_dir.as_deref())
}

fn command_for_in(tool: &str, app_dir: Option<&Path>) -> Command {
    match app_dir.and_then(|dir| resolve_tool(tool, dir)) {
        Some(path) => Command::new(path),
        None => Command::new(tool),
    }
}

#[cfg(test)]
#[path = "tests/tool_paths.rs"]
mod tests;
