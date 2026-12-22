//! Track descriptors, saved per-video choice and the default-track rules.

use std::path::{Path, PathBuf};

use super::languages::{canonical_language, language_matches};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleSource {
    Embedded,
    External,
}

/// One subtitle track as mpv reports it, enriched from the file name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleTrack {
    /// mpv track id (the value of `sid`).
    pub id: i64,
    pub source: SubtitleSource,
    pub codec: String,
    pub language: Option<String>,
    pub title: String,
    pub path: Option<PathBuf>,
    pub is_default: bool,
    pub is_forced: bool,
    pub is_sdh: bool,
}

impl SubtitleTrack {
    /// Stable identity used by the per-video saved choice.
    pub fn key(&self) -> String {
        match &self.path {
            Some(path) => format!("external:{}", path.display()),
            None => format!("embedded:{}", self.id),
        }
    }

    /// Menu label, e.g. `Vietnamese (forced) · movie.vi.forced.srt`.
    pub fn label(&self) -> String {
        let language = self.language.as_deref().unwrap_or("unknown");
        let mut label = language.to_string();
        if self.is_forced {
            label.push_str(" (forced)");
        }
        if self.is_sdh {
            label.push_str(" (SDH)");
        }
        let name = self
            .path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.title.clone());
        if !name.is_empty() {
            label.push_str(" · ");
            label.push_str(&name);
        }
        label
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavedChoice {
    /// Nothing stored: apply the selection rules.
    None,
    /// The user explicitly turned subtitles off.
    Off,
    /// The user picked a track (matched through its stable key).
    Track,
}

/// Saved per-video subtitle state.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoSubtitleState {
    pub choice: SavedChoice,
    pub track_key: String,
    pub delay_ms: i64,
    pub encoding: String,
}

impl Default for VideoSubtitleState {
    fn default() -> Self {
        Self {
            choice: SavedChoice::None,
            track_key: String::new(),
            delay_ms: 0,
            encoding: "auto".to_string(),
        }
    }
}

pub fn decode_choice(text: &str) -> (SavedChoice, String) {
    match text.trim() {
        "" | "none" => (SavedChoice::None, String::new()),
        "off" => (SavedChoice::Off, String::new()),
        other => (SavedChoice::Track, other.to_string()),
    }
}

/// Inputs of the default-track selection rules (spec §3.2).
pub struct SelectionInput<'a> {
    pub tracks: &'a [SubtitleTrack],
    pub preferred: &'a [String],
    pub audio_language: Option<&'a str>,
    pub saved: &'a VideoSubtitleState,
    pub sdh: bool,
    pub video_stem: &'a str,
}

/// Select the default subtitle track. `None` means subtitles are off.
pub fn select_track<'a>(input: &SelectionInput<'a>) -> Option<&'a SubtitleTrack> {
    let usable = |track: &&SubtitleTrack| input.sdh || !track.is_sdh;

    // Rule 1: the saved choice for this video, including Off.
    match input.saved.choice {
        SavedChoice::Off => return None,
        SavedChoice::Track => {
            if let Some(track) = input
                .tracks
                .iter()
                .filter(usable)
                .find(|track| track.key() == input.saved.track_key)
            {
                return Some(track);
            }
        }
        SavedChoice::None => {}
    }

    let audio_prefers = input.audio_language.is_some_and(|language| {
        language_matches(Some(language), input.preferred)
    });
    // Forced tracks win among language matches when the audio already is in
    // the preferred language.
    let rank_language = |tracks: &mut Vec<&SubtitleTrack>| {
        tracks.sort_by_key(|track| (!(audio_prefers && track.is_forced), track.id));
    };

    // Rule 2: external file in the preferred language.
    let mut matching: Vec<&SubtitleTrack> = input
        .tracks
        .iter()
        .filter(usable)
        .filter(|track| track.source == SubtitleSource::External)
        .filter(|track| language_matches(track.language.as_deref(), input.preferred))
        .collect();
    rank_language(&mut matching);
    if let Some(track) = matching.first() {
        return Some(track);
    }

    // Rule 3: embedded track in the preferred language.
    let mut matching: Vec<&SubtitleTrack> = input
        .tracks
        .iter()
        .filter(usable)
        .filter(|track| track.source == SubtitleSource::Embedded)
        .filter(|track| language_matches(track.language.as_deref(), input.preferred))
        .collect();
    rank_language(&mut matching);
    if let Some(track) = matching.first() {
        return Some(track);
    }

    // Rule 4: external file with the same name and no language code.
    if let Some(track) = input
        .tracks
        .iter()
        .filter(usable)
        .filter(|track| track.source == SubtitleSource::External)
        .filter(|track| track.language.is_none())
        .filter(|track| {
            track.path.as_ref().is_some_and(|path| {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().starts_with(input.video_stem))
                    .unwrap_or(false)
            })
        })
        .min_by_key(|track| track.id)
    {
        return Some(track);
    }

    // Rule 5: a track flagged default.
    if let Some(track) = input
        .tracks
        .iter()
        .filter(usable)
        .find(|track| track.is_default)
    {
        return Some(track);
    }

    // Rule 6: off.
    None
}

/// Language token from a subtitle file name (`movie.vi.forced.srt` → `vi`).
pub fn language_from_filename(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_string_lossy();
    let ignored = [
        "sub", "subs", "sdh", "cc", "hi", "forced", "default", "full", "vobsub", "idx",
    ];
    stem.split(['.', '_', '-'])
        .skip(1)
        .map(canonical_language)
        .find(|token| {
            token.len() <= 3
                && token.chars().all(|c| c.is_ascii_alphabetic())
                && !ignored.contains(&token.as_str())
        })
}

/// Forced/SDH flags guessed from a subtitle file name.
pub fn flags_from_filename(path: &Path) -> (bool, bool) {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let tokens: Vec<&str> = stem.split(['.', '_', '-']).collect();
    let forced = tokens.contains(&"forced");
    let sdh = tokens.iter().any(|token| matches!(*token, "sdh" | "cc" | "hi"));
    (forced, sdh)
}
