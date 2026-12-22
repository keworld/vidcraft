//! Subtitle preferences, track model and selection policy.
//!
//! Rendering and decoding are delegated to libmpv/libass; this module owns the
//! app-side policy that is unit-testable headless: preferred languages, mpv
//! option mapping, track descriptors, default-track selection rules and the
//! per-video settings key.
//!
//! Split by responsibility: [`prefs`] (global preferences and their mpv
//! mapping), [`languages`] (code normalization and matching), [`tracks`]
//! (track model and default-track rules), [`persist`] (per-video identity and
//! saved state) and [`encoding`] (encoding choices and detection).

mod encoding;
mod languages;
mod persist;
mod prefs;
mod tracks;

pub use encoding::*;
pub use persist::*;
pub use prefs::*;
pub use tracks::*;

use std::path::Path;

/// Maximum text subtitle file size we are willing to inspect (spec §5).
pub const MAX_TEXT_SUBTITLE_BYTES: u64 = 20 << 20;

/// Subtitle extensions accepted by the open dialog and drag-and-drop.
pub const EXTENSIONS: &[&str] = &[
    "srt", "ass", "ssa", "vtt", "sup", "idx", "sub", "smi", "srv3", "srv1", "sbv", "lrc",
    "ttml", "dfxp",
];

pub fn is_subtitle_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(extension))
        })
}

#[cfg(test)]
#[path = "../tests/subtitle.rs"]
mod tests;
