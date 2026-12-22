//! Global subtitle preferences and their mapping to mpv options.

use crate::settings::{keys, Settings};

use super::languages::preferred_languages;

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
            languages: settings.get(keys::SUBTITLE_PREFERRED_LANGUAGES).unwrap_or(&defaults.languages).to_string(),
            font: settings.get(keys::SUBTITLE_FONT).unwrap_or(&defaults.font).to_string(),
            font_size_percent: settings
                .get_f64(keys::SUBTITLE_FONT_SIZE_PERCENT)
                .map_or(defaults.font_size_percent, |v| v as f32)
                .clamp(2.0, 12.0),
            text_color: settings
                .get(keys::SUBTITLE_TEXT_COLOR)
                .filter(|v| parse_hex_rgb(v).is_some())
                .unwrap_or(&defaults.text_color)
                .to_string(),
            outline_px: settings
                .get_f64(keys::SUBTITLE_OUTLINE_PX)
                .map_or(defaults.outline_px, |v| v as f32)
                .clamp(0.0, 6.0),
            outline_color: settings
                .get(keys::SUBTITLE_OUTLINE_COLOR)
                .filter(|v| parse_hex_rgb(v).is_some())
                .unwrap_or(&defaults.outline_color)
                .to_string(),
            background_opacity: settings
                .get_int(keys::SUBTITLE_BACKGROUND_OPACITY)
                .map_or(defaults.background_opacity, |v| v.clamp(0, 100) as u8),
            bottom_margin_percent: settings
                .get_f64(keys::SUBTITLE_BOTTOM_MARGIN_PERCENT)
                .map_or(defaults.bottom_margin_percent, |v| v as f32)
                .clamp(0.0, 40.0),
            fallback_encoding: settings
                .get(keys::SUBTITLE_FALLBACK_ENCODING)
                .unwrap_or(&defaults.fallback_encoding)
                .to_string(),
            sdh: settings.get_bool(keys::SUBTITLE_SDH).unwrap_or(defaults.sdh),
            override_ass_style: settings
                .get_bool(keys::SUBTITLE_OVERRIDE_ASS_STYLE)
                .unwrap_or(defaults.override_ass_style),
        }
    }

    pub fn save(&self, settings: &mut Settings) {
        settings.set(keys::SUBTITLE_PREFERRED_LANGUAGES, &self.languages);
        settings.set(keys::SUBTITLE_FONT, &self.font);
        settings.set(keys::SUBTITLE_FONT_SIZE_PERCENT, self.font_size_percent);
        settings.set(keys::SUBTITLE_TEXT_COLOR, &self.text_color);
        settings.set(keys::SUBTITLE_OUTLINE_PX, self.outline_px);
        settings.set(keys::SUBTITLE_OUTLINE_COLOR, &self.outline_color);
        settings.set(keys::SUBTITLE_BACKGROUND_OPACITY, self.background_opacity);
        settings.set(keys::SUBTITLE_BOTTOM_MARGIN_PERCENT, self.bottom_margin_percent);
        settings.set(keys::SUBTITLE_FALLBACK_ENCODING, &self.fallback_encoding);
        settings.set(keys::SUBTITLE_SDH, self.sdh);
        settings.set(keys::SUBTITLE_OVERRIDE_ASS_STYLE, self.override_ass_style);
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
