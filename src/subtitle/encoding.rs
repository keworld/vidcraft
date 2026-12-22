//! Subtitle encoding choices and detection for external files.

use std::path::Path;

use super::MAX_TEXT_SUBTITLE_BYTES;

/// Encoding choices shown in the menus; the id is also the mpv codepage.
pub const ENCODINGS: &[(&str, &str)] = &[
    ("auto", "Auto"),
    ("utf-8", "UTF-8"),
    ("utf-16le", "UTF-16 LE"),
    ("utf-16be", "UTF-16 BE"),
    ("windows-1258", "Windows-1258 (Vietnamese)"),
    ("windows-1252", "Windows-1252"),
    ("iso-8859-1", "ISO-8859-1"),
];

pub fn encoding_label(id: &str) -> &str {
    ENCODINGS
        .iter()
        .find(|(key, _)| *key == id)
        .map_or(id, |(_, label)| label)
}

/// Detect an external subtitle encoding: BOM, strict UTF-8, then fallback.
/// Returns the mpv codepage id.
pub fn detect_encoding(path: &Path, fallback: &str) -> String {
    let Ok(metadata) = std::fs::metadata(path) else {
        return fallback.to_string();
    };
    if metadata.len() > MAX_TEXT_SUBTITLE_BYTES {
        return fallback.to_string();
    }
    let Ok(bytes) = std::fs::read(path) else {
        return fallback.to_string();
    };
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return "utf-8".to_string();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return "utf-16le".to_string();
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return "utf-16be".to_string();
    }
    if std::str::from_utf8(&bytes).is_ok() {
        return "utf-8".to_string();
    }
    fallback.to_string()
}
