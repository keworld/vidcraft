//! Media file types (port of `MediaTypes`).

use std::path::Path;

/// Supported media file extensions (same list as the source).
pub const EXTENSIONS: &[&str] = &[
    "3g2", "3gp", "asf", "avi", "flv", "m2ts", "m4v", "mkv", "mov", "mp4", "mpeg", "mpg", "mts",
    "ogv", "ts", "vob", "webm", "wmv", "m2v", "mpv", "mxf", "nut", "roq", "y4m", "aac", "ac3",
    "aiff", "alac", "ape", "flac", "m4a", "mp3", "oga", "ogg", "opus", "wav", "wma", "wv",
];

/// Is `path` a supported media file? The extension is compared
/// case-insensitively, like `QFileInfo::suffix`.
pub fn is_supported_file(path: &str) -> bool {
    let Some(extension) = Path::new(path).extension().and_then(|value| value.to_str()) else {
        return false;
    };
    EXTENSIONS
        .iter()
        .any(|supported| supported.eq_ignore_ascii_case(extension))
}

#[cfg(test)]
#[path = "../tests/library/media_types.rs"]
mod tests;
