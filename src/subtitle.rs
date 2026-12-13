//! Subtitle preferences, track model and selection policy.
//!
//! Rendering and decoding are delegated to libmpv/libass; this module owns the
//! app-side policy that is unit-testable headless: preferred languages, mpv
//! option mapping, track descriptors, default-track selection rules and the
//! per-video settings key.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::settings::Settings;

// ----- settings keys ---------------------------------------------------------

pub const KEY_LANGUAGES: &str = "subtitle/preferredLanguages";
pub const KEY_FONT: &str = "subtitle/font";
pub const KEY_FONT_SIZE: &str = "subtitle/fontSizePercent";
pub const KEY_TEXT_COLOR: &str = "subtitle/textColor";
pub const KEY_OUTLINE: &str = "subtitle/outlinePx";
pub const KEY_OUTLINE_COLOR: &str = "subtitle/outlineColor";
pub const KEY_BACKGROUND: &str = "subtitle/backgroundOpacity";
pub const KEY_BOTTOM_MARGIN: &str = "subtitle/bottomMarginPercent";
pub const KEY_FALLBACK_ENCODING: &str = "subtitle/fallbackEncoding";
pub const KEY_SDH: &str = "subtitle/sdh";
pub const KEY_ASS_OVERRIDE: &str = "subtitle/overrideAssStyle";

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

/// Bytes hashed from the start and end of a video for its identity.
const VIDEO_HASH_BYTES: u64 = 64 << 10;

// ----- preferences -----------------------------------------------------------

/// Global subtitle preferences (persisted in Settings).
#[derive(Debug, Clone, PartialEq)]
pub struct SubtitlePrefs {
    /// Comma-separated preferred languages, e.g. `vi,en`.
    pub languages: String,
    /// Empty means mpv's default sans-serif.
    pub font: String,
    /// Percent of the video height (2–12).
    pub font_size_percent: f32,
    /// `#RRGGBB`.
    pub text_color: String,
    /// Outline in px at 1080p (0–6).
    pub outline_px: f32,
    /// `#RRGGBB` outline colour.
    pub outline_color: String,
    /// Background opacity 0–100 %.
    pub background_opacity: u8,
    /// Bottom margin as percent of video height (0–40).
    pub bottom_margin_percent: f32,
    /// Encoding used when neither BOM nor valid UTF-8 decides.
    pub fallback_encoding: String,
    /// Prefer SDH/CC tracks.
    pub sdh: bool,
    /// Override ASS/SSA styling with the user's style.
    pub override_ass_style: bool,
}

impl Default for SubtitlePrefs {
    fn default() -> Self {
        Self {
            languages: "vi".to_string(),
            font: String::new(),
            font_size_percent: 5.0,
            text_color: "#FFFFFF".to_string(),
            outline_px: 2.0,
            outline_color: "#000000".to_string(),
            background_opacity: 0,
            bottom_margin_percent: 5.0,
            fallback_encoding: "windows-1258".to_string(),
            sdh: false,
            override_ass_style: false,
        }
    }
}

impl SubtitlePrefs {
    pub fn load(settings: &Settings) -> Self {
        let defaults = Self::default();
        Self {
            languages: settings.get(KEY_LANGUAGES).unwrap_or(&defaults.languages).to_string(),
            font: settings.get(KEY_FONT).unwrap_or(&defaults.font).to_string(),
            font_size_percent: settings
                .get_f64(KEY_FONT_SIZE)
                .map_or(defaults.font_size_percent, |v| v as f32)
                .clamp(2.0, 12.0),
            text_color: settings
                .get(KEY_TEXT_COLOR)
                .filter(|v| parse_hex_rgb(v).is_some())
                .unwrap_or(&defaults.text_color)
                .to_string(),
            outline_px: settings
                .get_f64(KEY_OUTLINE)
                .map_or(defaults.outline_px, |v| v as f32)
                .clamp(0.0, 6.0),
            outline_color: settings
                .get(KEY_OUTLINE_COLOR)
                .filter(|v| parse_hex_rgb(v).is_some())
                .unwrap_or(&defaults.outline_color)
                .to_string(),
            background_opacity: settings
                .get_int(KEY_BACKGROUND)
                .map_or(defaults.background_opacity, |v| v.clamp(0, 100) as u8),
            bottom_margin_percent: settings
                .get_f64(KEY_BOTTOM_MARGIN)
                .map_or(defaults.bottom_margin_percent, |v| v as f32)
                .clamp(0.0, 40.0),
            fallback_encoding: settings
                .get(KEY_FALLBACK_ENCODING)
                .unwrap_or(&defaults.fallback_encoding)
                .to_string(),
            sdh: settings.get_bool(KEY_SDH).unwrap_or(defaults.sdh),
            override_ass_style: settings
                .get_bool(KEY_ASS_OVERRIDE)
                .unwrap_or(defaults.override_ass_style),
        }
    }

    pub fn save(&self, settings: &mut Settings) {
        settings.set(KEY_LANGUAGES, &self.languages);
        settings.set(KEY_FONT, &self.font);
        settings.set(KEY_FONT_SIZE, self.font_size_percent);
        settings.set(KEY_TEXT_COLOR, &self.text_color);
        settings.set(KEY_OUTLINE, self.outline_px);
        settings.set(KEY_OUTLINE_COLOR, &self.outline_color);
        settings.set(KEY_BACKGROUND, self.background_opacity);
        settings.set(KEY_BOTTOM_MARGIN, self.bottom_margin_percent);
        settings.set(KEY_FALLBACK_ENCODING, &self.fallback_encoding);
        settings.set(KEY_SDH, self.sdh);
        settings.set(KEY_ASS_OVERRIDE, self.override_ass_style);
    }

    /// Preferred languages as a normalized list.
    pub fn preferred_languages(&self) -> Vec<String> {
        preferred_languages(&self.languages)
    }

    /// mpv `sub-font-size` (default 38 is 5 % of a 720p reference).
    pub fn mpv_font_size(&self) -> f64 {
        font_size_to_mpv(self.font_size_percent)
    }

    /// mpv `sub-margin-y` (default 34 is ~5 % of a 720p reference).
    pub fn mpv_margin_y(&self) -> i64 {
        margin_to_mpv(self.bottom_margin_percent)
    }

    /// mpv `sub-outline-size` (mpv's default 1.65 ≈ 2 px at 1080p).
    pub fn mpv_outline(&self) -> f64 {
        outline_to_mpv(self.outline_px)
    }

    /// mpv `sub-color` as `#AARRGGBB`.
    pub fn mpv_text_color(&self) -> String {
        let rgb = parse_hex_rgb(&self.text_color).unwrap_or((255, 255, 255));
        mpv_color(rgb, 255)
    }

    /// mpv `sub-outline-color` as `#AARRGGBB`.
    pub fn mpv_outline_color(&self) -> String {
        let rgb = parse_hex_rgb(&self.outline_color).unwrap_or((0, 0, 0));
        mpv_color(rgb, 255)
    }

    /// mpv `sub-back-color` as `#AARRGGBB`.
    pub fn mpv_back_color(&self) -> String {
        mpv_color((0, 0, 0), opacity_to_alpha(self.background_opacity))
    }

    /// mpv `sub-ass-override`.
    pub fn mpv_ass_override(&self) -> &'static str {
        if self.override_ass_style {
            "yes"
        } else {
            "no"
        }
    }
}

pub fn font_size_to_mpv(percent: f32) -> f64 {
    f64::from(percent.clamp(2.0, 12.0)) * 7.6
}

pub fn margin_to_mpv(percent: f32) -> i64 {
    (f64::from(percent.clamp(0.0, 40.0)) * 6.8).round() as i64
}

pub fn outline_to_mpv(px: f32) -> f64 {
    f64::from(px.clamp(0.0, 6.0)) * (2.0 / 3.0)
}

/// mpv `sub-margin-y-offset` that keeps subtitles above a panel of
/// `panel_height` on a `video_height`-tall surface (mpv's 720p reference).
pub fn margin_offset_for_panel(panel_height: f32, video_height: f32) -> i64 {
    if video_height <= 0.0 {
        return 0;
    }
    (f64::from(panel_height.max(0.0)) * 720.0 / f64::from(video_height)).round() as i64
}

pub fn opacity_to_alpha(percent: u8) -> u8 {
    ((u16::from(percent.min(100)) * 255 + 50) / 100) as u8
}

/// Parse `#RRGGBB` (the `#` is optional).
pub fn parse_hex_rgb(text: &str) -> Option<(u8, u8, u8)> {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some((
        u8::from_str_radix(&hex[0..2], 16).ok()?,
        u8::from_str_radix(&hex[2..4], 16).ok()?,
        u8::from_str_radix(&hex[4..6], 16).ok()?,
    ))
}

/// mpv color literal `#AARRGGBB`.
pub fn mpv_color((r, g, b): (u8, u8, u8), alpha: u8) -> String {
    format!("#{alpha:02X}{r:02X}{g:02X}{b:02X}")
}

// ----- languages -------------------------------------------------------------

/// Split a language list and normalize it (`vi, en` → `["vi","en"]`).
pub fn preferred_languages(text: &str) -> Vec<String> {
    let mut languages = Vec::new();
    for part in text.split([',', ';', ' ']) {
        let language = canonical_language(part);
        if !language.is_empty() && !languages.contains(&language) {
            languages.push(language);
        }
    }
    languages
}

/// Lowercase language code; common ISO-639-2 codes map to ISO-639-1.
pub fn canonical_language(code: &str) -> String {
    let code = code.trim().to_ascii_lowercase();
    let primary = code.split(['-', '_']).next().unwrap_or("");
    let short = match primary {
        "vie" => "vi",
        "eng" => "en",
        "jpn" => "ja",
        "kor" => "ko",
        "chi" | "zho" => "zh",
        "fra" | "fre" => "fr",
        "deu" | "ger" => "de",
        "spa" => "es",
        "por" => "pt",
        "rus" => "ru",
        "tha" => "th",
        "ind" => "id",
        other => other,
    };
    short.to_string()
}

/// Whether a track language matches one of the preferred languages.
pub fn language_matches(track: Option<&str>, preferred: &[String]) -> bool {
    let Some(track) = track else {
        return false;
    };
    let track = canonical_language(track);
    preferred.contains(&track)
}

// ----- tracks ----------------------------------------------------------------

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

impl VideoSubtitleState {
    pub fn encode_choice(&self) -> &str {
        match self.choice {
            SavedChoice::None => "none",
            SavedChoice::Off => "off",
            SavedChoice::Track => &self.track_key,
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

// ----- per-video identity -----------------------------------------------------

/// Identity of a video independent of its name: size plus head/tail hashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoKey {
    pub size: u64,
    pub head: u64,
    pub tail: u64,
}

impl VideoKey {
    pub fn for_path(path: &Path) -> Option<Self> {
        let mut file = std::fs::File::open(path).ok()?;
        let size = file.metadata().ok()?.len();
        let mut head = vec![0u8; VIDEO_HASH_BYTES.min(size) as usize];
        file.read_exact(&mut head).ok()?;
        let tail_len = VIDEO_HASH_BYTES.min(size) as usize;
        file.seek(SeekFrom::End(-(tail_len as i64))).ok()?;
        let mut tail = vec![0u8; tail_len];
        file.read_exact(&mut tail).ok()?;
        Some(Self {
            size,
            head: fnv1a(&head),
            tail: fnv1a(&tail),
        })
    }

    /// Stable settings key.
    pub fn id(&self) -> String {
        format!("{:x}-{:016x}-{:016x}", self.size, self.head, self.tail)
    }
}

/// FNV-1a 64-bit, stable across runs and Rust versions.
pub fn fnv1a(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in data {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn video_setting(key: &str, field: &str) -> String {
    format!("subtitle/video/{key}/{field}")
}

pub fn load_video_state(settings: &Settings, key: &str) -> VideoSubtitleState {
    let (choice, track_key) = decode_choice(
        settings
            .get(&video_setting(key, "track"))
            .unwrap_or("none"),
    );
    VideoSubtitleState {
        choice,
        track_key,
        delay_ms: settings
            .get_int(&video_setting(key, "delayMs"))
            .unwrap_or(0),
        encoding: settings
            .get(&video_setting(key, "encoding"))
            .unwrap_or("auto")
            .to_string(),
    }
}

pub fn save_video_state(settings: &mut Settings, key: &str, state: &VideoSubtitleState) {
    let value = match state.choice {
        SavedChoice::None => "none".to_string(),
        SavedChoice::Off => "off".to_string(),
        SavedChoice::Track => state.track_key.clone(),
    };
    settings.set(&video_setting(key, "track"), value);
    settings.set(&video_setting(key, "delayMs"), state.delay_ms);
    settings.set(&video_setting(key, "encoding"), &state.encoding);
}

// ----- encoding --------------------------------------------------------------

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

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: i64, source: SubtitleSource, language: Option<&str>) -> SubtitleTrack {
        SubtitleTrack {
            id,
            source,
            codec: "subrip".to_string(),
            language: language.map(str::to_string),
            title: String::new(),
            path: match source {
                SubtitleSource::External => Some(PathBuf::from(format!("/media/movie.{id}.srt"))),
                SubtitleSource::Embedded => None,
            },
            is_default: false,
            is_forced: false,
            is_sdh: false,
        }
    }

    #[test]
    fn language_lists_normalize() {
        assert_eq!(preferred_languages("vi, en; vie"), vec!["vi", "en"]);
        assert_eq!(canonical_language("VIE"), "vi");
        assert_eq!(canonical_language("en-US"), "en");
    }

    #[test]
    fn mpv_option_mapping_uses_the_720p_reference() {
        assert_eq!(font_size_to_mpv(5.0), 38.0);
        assert_eq!(margin_to_mpv(5.0), 34);
        assert!((outline_to_mpv(3.0) - 2.0).abs() < 1e-9);
        assert_eq!(opacity_to_alpha(0), 0);
        assert_eq!(opacity_to_alpha(100), 255);
        // An 80 px control panel over a 360 px video needs 160 mpv units.
        assert_eq!(margin_offset_for_panel(80.0, 360.0), 160);
        assert_eq!(margin_offset_for_panel(80.0, 0.0), 0);
    }

    #[test]
    fn colors_use_mpv_aarrggbb() {
        assert_eq!(parse_hex_rgb("#FFFFFF"), Some((255, 255, 255)));
        assert_eq!(parse_hex_rgb("00ff00"), Some((0, 255, 0)));
        assert_eq!(parse_hex_rgb("#FFF"), None);
        assert_eq!(mpv_color((255, 255, 255), 255), "#FFFFFFFF");
        assert_eq!(mpv_color((0, 0, 0), 0), "#00000000");
    }

    #[test]
    fn saved_choice_round_trips() {
        assert_eq!(decode_choice("off"), (SavedChoice::Off, String::new()));
        assert_eq!(decode_choice("none"), (SavedChoice::None, String::new()));
        assert_eq!(
            decode_choice("external:/media/a.srt"),
            (SavedChoice::Track, "external:/media/a.srt".to_string())
        );
    }

    #[test]
    fn selection_prefers_saved_then_language_then_default() {
        let tracks = vec![
            track(1, SubtitleSource::Embedded, Some("en")),
            track(2, SubtitleSource::External, Some("vi")),
            track(3, SubtitleSource::Embedded, Some("vi")),
        ];
        let preferred = vec!["vi".to_string()];
        {
            let saved = VideoSubtitleState::default();
            let input = SelectionInput {
                tracks: &tracks,
                preferred: &preferred,
                audio_language: Some("vi"),
                saved: &saved,
                sdh: false,
                video_stem: "movie",
            };
            // Rule 2: external Vietnamese wins over the embedded one.
            assert_eq!(select_track(&input).map(|t| t.id), Some(2));
        }
        {
            let saved = VideoSubtitleState {
                choice: SavedChoice::Track,
                track_key: tracks[0].key(),
                ..Default::default()
            };
            let input = SelectionInput {
                tracks: &tracks,
                preferred: &preferred,
                audio_language: Some("vi"),
                saved: &saved,
                sdh: false,
                video_stem: "movie",
            };
            // Rule 1: a saved track wins over the language rules.
            assert_eq!(select_track(&input).map(|t| t.id), Some(1));
        }
        {
            let saved = VideoSubtitleState {
                choice: SavedChoice::Off,
                ..Default::default()
            };
            let input = SelectionInput {
                tracks: &tracks,
                preferred: &preferred,
                audio_language: Some("vi"),
                saved: &saved,
                sdh: false,
                video_stem: "movie",
            };
            // Rule 1: a saved "Off" stays off.
            assert_eq!(select_track(&input).map(|t| t.id), None);
        }
    }

    #[test]
    fn selection_falls_back_to_default_then_off() {
        let tracks = vec![track(1, SubtitleSource::Embedded, Some("en"))];
        let preferred = vec!["vi".to_string()];
        let saved = VideoSubtitleState::default();
        let input = SelectionInput {
            tracks: &tracks,
            preferred: &preferred,
            audio_language: None,
            saved: &saved,
            sdh: false,
            video_stem: "movie",
        };
        assert_eq!(select_track(&input).map(|t| t.id), None);
        let mut default_track = track(1, SubtitleSource::Embedded, Some("en"));
        default_track.is_default = true;
        let tracks = vec![default_track];
        let input = SelectionInput {
            tracks: &tracks,
            preferred: &preferred,
            audio_language: None,
            saved: &saved,
            sdh: false,
            video_stem: "movie",
        };
        assert_eq!(select_track(&input).map(|t| t.id), Some(1));
    }

    #[test]
    fn sdh_tracks_are_skipped_unless_enabled() {
        let mut track = track(1, SubtitleSource::External, Some("vi"));
        track.is_sdh = true;
        let tracks = [track];
        let saved = VideoSubtitleState::default();
        let mut input = SelectionInput {
            tracks: &tracks,
            preferred: &["vi".to_string()],
            audio_language: None,
            saved: &saved,
            sdh: false,
            video_stem: "movie",
        };
        assert_eq!(select_track(&input).map(|t| t.id), None);
        input.sdh = true;
        assert_eq!(select_track(&input).map(|t| t.id), Some(1));
    }

    #[test]
    fn file_name_language_and_flags_are_parsed() {
        let path = Path::new("/media/movie.vi.forced.srt");
        assert_eq!(language_from_filename(path), Some("vi".to_string()));
        assert_eq!(flags_from_filename(path), (true, false));
        let path = Path::new("/media/movie.en.sdh.srt");
        assert_eq!(language_from_filename(path), Some("en".to_string()));
        assert_eq!(flags_from_filename(path), (false, true));
        assert_eq!(language_from_filename(Path::new("/media/movie.srt")), None);
    }

    #[test]
    fn video_key_is_content_based_and_name_independent() {
        let dir = std::env::temp_dir().join(format!("vidcraft-subtest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.mkv");
        let b = dir.join("renamed.mkv");
        std::fs::write(&a, vec![7u8; 1024]).unwrap();
        std::fs::copy(&a, &b).unwrap();
        assert_eq!(VideoKey::for_path(&a), VideoKey::for_path(&b));
        std::fs::write(&a, vec![8u8; 1024]).unwrap();
        assert_ne!(VideoKey::for_path(&a), VideoKey::for_path(&b));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn encoding_detection_prefers_bom_then_utf8_then_fallback() {
        let dir = std::env::temp_dir().join(format!("vidcraft-enc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let utf8 = dir.join("a.srt");
        std::fs::write(&utf8, "xin chào").unwrap();
        assert_eq!(detect_encoding(&utf8, "windows-1258"), "utf-8");
        let utf16 = dir.join("b.srt");
        std::fs::write(&utf16, [0xFF, 0xFE, b'a', 0]).unwrap();
        assert_eq!(detect_encoding(&utf16, "windows-1258"), "utf-16le");
        let legacy = dir.join("c.srt");
        std::fs::write(&legacy, [0xC0, 0xD7]).unwrap();
        assert_eq!(detect_encoding(&legacy, "windows-1258"), "windows-1258");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
