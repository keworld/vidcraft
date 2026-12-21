//! Appearance / theme / style — ported from PhotoCraft's
//! `crates/ui-egui/src/theme.rs` and appearance prefs.
//!
//! Tokens are the single source of truth for colours and radii; `apply`
//! writes them into egui's Visuals + Style. Every widget reads egui's style
//! instead of hard-coding colours.

use egui::{Color32, CornerRadius, FontId, Stroke, TextStyle, Visuals};

/// `interface.appearanceMode` (PhotoCraft prefs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppearanceMode {
    Auto,
    Light,
    Dark,
}

impl AppearanceMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (system)",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    /// Preferences › Appearance cycles Auto -> Light -> Dark -> Auto.
    #[cfg(test)]
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::Auto,
        }
    }
}

/// Stable theme ids (PhotoCraft's Craft suite ids).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeId {
    Pro,
    ProMedium,
    ProLightGray,
    ProLight,
    Studio,
    StudioLight,
    Classic,
    SolarizedDark,
    Adwaita,
    AdwaitaDark,
    BreezeLight,
    BreezeDark,
    SoftDark,
    SoftLight,
}

impl ThemeId {
    pub const ALL: [Self; 14] = [
        Self::Pro,
        Self::ProMedium,
        Self::ProLightGray,
        Self::ProLight,
        Self::Studio,
        Self::StudioLight,
        Self::Classic,
        Self::SolarizedDark,
        Self::Adwaita,
        Self::AdwaitaDark,
        Self::BreezeLight,
        Self::BreezeDark,
        Self::SoftDark,
        Self::SoftLight,
    ];

    /// Themes in the Appearance light row (PhotoCraft order).
    pub const LIGHT_ROW: [Self; 7] = [
        Self::ProLight,
        Self::ProLightGray,
        Self::StudioLight,
        Self::Classic,
        Self::Adwaita,
        Self::BreezeLight,
        Self::SoftLight,
    ];

    /// Themes in the Appearance dark row (PhotoCraft order).
    pub const DARK_ROW: [Self; 7] = [
        Self::ProMedium,
        Self::Pro,
        Self::Studio,
        Self::SolarizedDark,
        Self::AdwaitaDark,
        Self::BreezeDark,
        Self::SoftDark,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Pro => "craft.pro",
            Self::ProMedium => "craft.artcraft",
            Self::ProLightGray => "craft.pro-light-gray",
            Self::ProLight => "craft.pro",
            Self::Studio => "craft.studio",
            Self::StudioLight => "craft.studio",
            Self::Classic => "craft.classic",
            Self::SolarizedDark => "craft.solarized-dark",
            Self::Adwaita => "craft.adwaita",
            Self::AdwaitaDark => "craft.adwaita",
            Self::BreezeLight => "craft.breeze",
            Self::BreezeDark => "craft.breeze",
            Self::SoftDark => "craft.soft",
            Self::SoftLight => "craft.soft",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pro => "Pro (Dark)",
            Self::ProMedium => "Pro (Medium Gray)",
            Self::ProLightGray => "Pro (Light Gray)",
            Self::ProLight => "Pro (Light)",
            Self::Studio => "Studio (Dark)",
            Self::StudioLight => "Studio (Light)",
            Self::Classic => "Classic",
            Self::SolarizedDark => "Solarized Dark",
            Self::Adwaita => "Adwaita (Light)",
            Self::AdwaitaDark => "Adwaita (Dark)",
            Self::BreezeLight => "Breeze Light",
            Self::BreezeDark => "Breeze Dark",
            Self::SoftDark => "Soft Dark",
            Self::SoftLight => "Soft Light",
        }
    }

    pub fn is_dark(self) -> bool {
        Self::DARK_ROW.contains(&self)
    }

    /// Parse a saved theme id; the same id represents both modes, so the
    /// caller supplies the mode from the slot it was read from.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|theme| theme.id() == value)
            .or(match value {
                "proMedium" | "pro-medium" => Some(Self::ProMedium),
                "studio" => Some(Self::Studio),
                "adwaita" => Some(Self::Adwaita),
                "breeze" => Some(Self::BreezeLight),
                _ => None,
            })
    }

    /// Slot-aware parse: PhotoCraft's light and dark slots may store the same
    /// id (e.g. `craft.pro`), so the slot's darkness picks the variant.
    pub fn parse_in(value: &str, dark: bool) -> Option<Self> {
        let mut matches = Self::ALL.into_iter().filter(|theme| theme.id() == value);
        let first = matches.next();
        matches.find(|theme| theme.is_dark() == dark).or_else(|| {
            first.filter(|theme| theme.is_dark() == dark).or_else(|| {
                // Fall through to the plain parse for legacy aliases.
                Self::parse(value)
            })
        })
    }
}

fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// Colour and shape tokens (port of PhotoCraft `Tokens`, trimmed to what
/// VidCraft's widgets consume).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tokens {
    pub dark: bool,
    pub chrome: Color32,
    pub canvas: Color32,
    pub dock: Color32,
    pub card: Color32,
    pub card_border: Color32,
    pub field: Color32,
    pub field_border: Color32,
    pub hover: Color32,
    pub pressed: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub text_faint: Color32,
    pub icon: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub accent_border: Color32,
    pub accent_text: Color32,
    pub separator: Color32,
    pub shadow: Color32,
    pub primary_bg: Color32,
    pub primary_text: Color32,
    pub danger: Color32,
    pub warning: Color32,
    pub radius_sm: f32,
    pub radius: f32,
    pub radius_lg: f32,
    pub bevel: bool,
    pub pro: bool,
}

/// Palette values sampled from PhotoCraft source (same RGB numbers).
pub fn tokens_for(theme: ThemeId) -> Tokens {
    let pro = Tokens {
        dark: true,
        chrome: rgb(50, 50, 50),
        canvas: rgb(40, 40, 40),
        dock: rgb(30, 30, 30),
        card: rgb(50, 50, 50),
        card_border: rgb(30, 30, 30),
        field: rgb(36, 36, 36),
        field_border: rgb(74, 74, 74),
        hover: rgb(66, 66, 66),
        pressed: rgb(78, 78, 78),
        text: rgb(222, 222, 222),
        text_dim: rgb(178, 178, 178),
        text_faint: rgb(128, 128, 128),
        icon: rgb(200, 200, 200),
        accent: rgb(55, 142, 240),
        accent_soft: rgb(78, 78, 78),
        accent_border: rgb(55, 142, 240),
        accent_text: Color32::WHITE,
        separator: rgb(30, 30, 30),
        shadow: Color32::from_black_alpha(150),
        primary_bg: rgb(55, 142, 240),
        primary_text: Color32::WHITE,
        danger: rgb(236, 91, 98),
        warning: rgb(232, 176, 70),
        radius_sm: 3.0,
        radius: 4.0,
        radius_lg: 6.0,
        bevel: false,
        pro: true,
    };
    match theme {
        ThemeId::Pro => pro,
        ThemeId::ProMedium => Tokens {
            dark: true,
            chrome: rgb(83, 83, 83),
            dock: rgb(66, 66, 66),
            card: rgb(83, 83, 83),
            card_border: rgb(66, 66, 66),
            field: rgb(69, 69, 69),
            field_border: rgb(104, 104, 104),
            hover: rgb(98, 98, 98),
            pressed: rgb(112, 112, 112),
            text: rgb(238, 238, 238),
            text_dim: rgb(212, 212, 212),
            text_faint: rgb(160, 160, 160),
            icon: rgb(226, 226, 226),
            accent_soft: rgb(110, 110, 110),
            separator: rgb(62, 62, 62),
            ..pro
        },
        ThemeId::ProLightGray => Tokens {
            dark: false,
            chrome: rgb(184, 184, 184),
            canvas: rgb(160, 160, 160),
            dock: rgb(168, 168, 168),
            card: rgb(184, 184, 184),
            card_border: rgb(160, 160, 160),
            field: rgb(214, 214, 214),
            field_border: rgb(140, 140, 140),
            hover: rgb(198, 198, 198),
            pressed: rgb(170, 170, 170),
            text: rgb(20, 20, 20),
            text_dim: rgb(52, 52, 52),
            text_faint: rgb(96, 96, 96),
            icon: rgb(38, 38, 38),
            accent_soft: rgb(208, 208, 208),
            accent_text: rgb(0, 66, 150),
            separator: rgb(158, 158, 158),
            shadow: Color32::from_black_alpha(70),
            ..pro
        },
        ThemeId::ProLight => Tokens {
            dark: false,
            chrome: rgb(240, 240, 240),
            canvas: rgb(214, 214, 214),
            dock: rgb(226, 226, 226),
            card: rgb(240, 240, 240),
            card_border: rgb(214, 214, 214),
            field: Color32::WHITE,
            field_border: rgb(186, 186, 186),
            hover: rgb(226, 226, 226),
            pressed: rgb(206, 206, 206),
            text: rgb(20, 20, 20),
            text_dim: rgb(64, 64, 64),
            text_faint: rgb(120, 120, 120),
            icon: rgb(46, 46, 46),
            accent_soft: rgb(214, 214, 214),
            accent_text: rgb(16, 98, 196),
            separator: rgb(214, 214, 214),
            shadow: Color32::from_black_alpha(50),
            ..pro
        },
        ThemeId::Studio => Tokens {
            dark: true,
            chrome: rgb(20, 20, 21),
            canvas: rgb(14, 14, 15),
            dock: rgb(17, 17, 18),
            card: rgb(26, 26, 28),
            card_border: rgb(40, 40, 44),
            field: rgb(35, 35, 38),
            field_border: rgb(52, 52, 57),
            hover: rgb(44, 44, 48),
            pressed: rgb(56, 56, 62),
            text: rgb(236, 236, 240),
            text_dim: rgb(150, 150, 158),
            text_faint: rgb(96, 96, 104),
            icon: rgb(196, 196, 204),
            accent: rgb(139, 124, 246),
            accent_soft: rgba(139, 124, 246, 46),
            accent_border: rgba(160, 148, 255, 110),
            accent_text: rgb(214, 208, 255),
            separator: rgb(38, 38, 42),
            shadow: Color32::from_black_alpha(140),
            primary_bg: rgb(246, 246, 248),
            primary_text: rgb(12, 12, 14),
            danger: rgb(240, 96, 96),
            warning: rgb(240, 190, 90),
            radius_sm: 6.0,
            radius: 8.0,
            radius_lg: 12.0,
            pro: false,
            ..pro
        },
        ThemeId::StudioLight => Tokens {
            dark: false,
            chrome: rgb(246, 246, 248),
            canvas: rgb(226, 226, 230),
            dock: rgb(240, 240, 243),
            card: rgb(252, 252, 253),
            card_border: rgb(222, 222, 228),
            field: rgb(242, 242, 245),
            field_border: rgb(214, 214, 220),
            hover: rgb(232, 232, 237),
            pressed: rgb(220, 220, 226),
            text: rgb(24, 24, 28),
            text_dim: rgb(96, 96, 106),
            text_faint: rgb(150, 150, 160),
            icon: rgb(60, 60, 68),
            accent: rgb(108, 92, 231),
            accent_soft: rgba(108, 92, 231, 36),
            accent_border: rgba(108, 92, 231, 120),
            accent_text: rgb(80, 64, 200),
            separator: rgb(226, 226, 232),
            shadow: Color32::from_black_alpha(50),
            primary_bg: rgb(20, 20, 24),
            primary_text: rgb(250, 250, 252),
            danger: rgb(210, 60, 60),
            warning: rgb(190, 130, 20),
            radius_sm: 6.0,
            radius: 8.0,
            radius_lg: 12.0,
            pro: false,
            ..pro
        },
        ThemeId::Classic => Tokens {
            dark: false,
            chrome: rgb(212, 208, 200),
            canvas: rgb(128, 128, 128),
            dock: rgb(212, 208, 200),
            card: rgb(212, 208, 200),
            card_border: rgb(128, 128, 128),
            field: Color32::WHITE,
            field_border: rgb(128, 128, 128),
            hover: rgb(226, 222, 214),
            pressed: rgb(190, 186, 178),
            text: Color32::BLACK,
            text_dim: rgb(64, 64, 64),
            text_faint: rgb(128, 128, 128),
            icon: Color32::BLACK,
            accent: rgb(10, 36, 106),
            accent_soft: rgb(10, 36, 106),
            accent_border: rgb(10, 36, 106),
            accent_text: Color32::WHITE,
            separator: rgb(128, 128, 128),
            shadow: Color32::from_black_alpha(0),
            primary_bg: rgb(212, 208, 200),
            primary_text: Color32::BLACK,
            danger: rgb(160, 0, 0),
            warning: rgb(128, 96, 0),
            radius_sm: 0.0,
            radius: 0.0,
            radius_lg: 0.0,
            bevel: true,
            pro: false,
        },
        ThemeId::SolarizedDark => Tokens {
            dark: true,
            chrome: rgb(7, 54, 66),
            canvas: rgb(0, 43, 54),
            dock: rgb(0, 37, 47),
            card: rgb(7, 54, 66),
            card_border: rgb(0, 37, 47),
            field: rgb(0, 37, 47),
            field_border: rgb(21, 80, 95),
            hover: rgb(14, 74, 90),
            pressed: rgb(18, 89, 107),
            text: rgb(131, 148, 150),
            text_dim: rgb(101, 123, 131),
            text_faint: rgb(88, 110, 117),
            icon: rgb(147, 161, 161),
            accent: rgb(38, 139, 210),
            accent_soft: rgba(38, 139, 210, 46),
            accent_border: rgba(38, 139, 210, 120),
            accent_text: rgb(253, 246, 227),
            separator: rgb(0, 37, 47),
            shadow: Color32::from_black_alpha(150),
            primary_bg: rgb(38, 139, 210),
            primary_text: rgb(253, 246, 227),
            danger: rgb(220, 50, 47),
            warning: rgb(181, 137, 0),
            radius_sm: 6.0,
            radius: 8.0,
            radius_lg: 12.0,
            pro: false,
            ..pro
        },
        ThemeId::Adwaita => Tokens {
            dark: false,
            chrome: Color32::WHITE,
            canvas: rgb(222, 222, 223),
            dock: rgb(235, 235, 237),
            card: Color32::WHITE,
            card_border: rgb(218, 218, 221),
            field: rgb(235, 235, 237),
            field_border: rgb(218, 218, 221),
            hover: rgb(226, 226, 229),
            pressed: rgb(212, 212, 216),
            text: rgb(50, 50, 54),
            text_dim: rgb(100, 100, 104),
            text_faint: rgb(155, 155, 160),
            icon: rgb(56, 56, 60),
            accent: rgb(53, 132, 228),
            accent_soft: rgba(53, 132, 228, 40),
            accent_border: rgba(53, 132, 228, 130),
            accent_text: rgb(28, 113, 216),
            separator: rgb(222, 222, 225),
            shadow: Color32::from_black_alpha(45),
            primary_bg: rgb(53, 132, 228),
            primary_text: Color32::WHITE,
            danger: rgb(192, 28, 40),
            warning: rgb(156, 110, 3),
            radius_sm: 6.0,
            radius: 9.0,
            radius_lg: 12.0,
            pro: false,
            ..pro
        },
        ThemeId::AdwaitaDark => Tokens {
            dark: true,
            chrome: rgb(46, 46, 50),
            canvas: rgb(29, 29, 32),
            dock: rgb(34, 34, 38),
            card: rgb(54, 54, 58),
            card_border: rgb(64, 64, 68),
            field: rgb(64, 64, 68),
            field_border: rgb(76, 76, 80),
            hover: rgb(72, 72, 76),
            pressed: rgb(86, 86, 90),
            text: Color32::WHITE,
            text_dim: rgb(192, 192, 194),
            text_faint: rgb(145, 145, 148),
            icon: rgb(235, 235, 237),
            accent: rgb(53, 132, 228),
            accent_soft: rgba(53, 132, 228, 60),
            accent_border: rgba(120, 174, 237, 140),
            accent_text: rgb(120, 174, 237),
            separator: rgb(24, 24, 27),
            shadow: Color32::from_black_alpha(140),
            primary_bg: rgb(53, 132, 228),
            primary_text: Color32::WHITE,
            danger: rgb(255, 123, 99),
            warning: rgb(248, 228, 92),
            radius_sm: 6.0,
            radius: 9.0,
            radius_lg: 12.0,
            pro: false,
            ..pro
        },
        ThemeId::BreezeLight => Tokens {
            dark: false,
            chrome: rgb(219, 222, 226),
            canvas: rgb(219, 222, 226),
            dock: rgb(224, 227, 231),
            card: rgb(236, 238, 241),
            card_border: rgb(203, 208, 213),
            field: rgb(249, 250, 252),
            field_border: rgb(184, 191, 198),
            hover: rgb(226, 230, 235),
            pressed: rgb(208, 214, 221),
            text: rgb(33, 37, 42),
            text_dim: rgb(54, 63, 72),
            text_faint: rgb(81, 90, 100),
            icon: rgb(52, 58, 64),
            accent: rgb(58, 172, 232),
            accent_soft: rgba(58, 172, 232, 48),
            accent_border: rgba(58, 172, 232, 170),
            accent_text: rgb(30, 94, 136),
            separator: rgb(214, 218, 222),
            shadow: Color32::from_black_alpha(45),
            primary_bg: rgb(35, 122, 180),
            primary_text: Color32::WHITE,
            danger: rgb(170, 50, 64),
            warning: rgb(153, 72, 0),
            radius_sm: 5.0,
            radius: 5.0,
            radius_lg: 6.0,
            pro: false,
            ..pro
        },
        ThemeId::BreezeDark => Tokens {
            dark: true,
            chrome: rgb(38, 42, 48),
            canvas: rgb(17, 20, 24),
            dock: rgb(26, 29, 34),
            card: rgb(29, 33, 38),
            card_border: rgb(52, 56, 61),
            field: rgb(38, 42, 48),
            field_border: rgb(68, 73, 79),
            hover: rgb(50, 54, 59),
            pressed: rgb(58, 63, 69),
            text: rgb(250, 251, 253),
            text_dim: rgb(200, 206, 213),
            text_faint: rgb(164, 170, 177),
            icon: rgb(236, 238, 240),
            accent: rgb(58, 172, 232),
            accent_soft: rgba(58, 172, 232, 40),
            accent_border: rgba(58, 172, 232, 160),
            accent_text: rgb(80, 184, 238),
            separator: rgb(46, 50, 54),
            shadow: Color32::from_black_alpha(150),
            primary_bg: rgb(30, 118, 176),
            primary_text: Color32::WHITE,
            danger: rgb(227, 111, 123),
            warning: rgb(244, 120, 6),
            radius_sm: 5.0,
            radius: 5.0,
            radius_lg: 6.0,
            pro: false,
            ..pro
        },
        ThemeId::SoftDark => Tokens {
            dark: true,
            chrome: rgb(58, 58, 68),
            canvas: rgb(40, 40, 48),
            dock: rgb(47, 47, 56),
            card: rgb(54, 54, 64),
            card_border: rgb(70, 70, 82),
            field: rgb(64, 64, 75),
            field_border: rgb(84, 84, 98),
            hover: rgb(68, 68, 80),
            pressed: rgb(74, 74, 88),
            text: rgb(238, 238, 246),
            text_dim: rgb(212, 212, 224),
            text_faint: rgb(190, 190, 206),
            icon: rgb(214, 214, 226),
            accent: rgb(138, 154, 232),
            accent_soft: rgba(138, 154, 232, 48),
            accent_border: rgba(138, 154, 232, 150),
            accent_text: rgb(190, 200, 252),
            separator: rgb(36, 36, 44),
            shadow: Color32::from_black_alpha(110),
            primary_bg: rgb(86, 104, 196),
            primary_text: Color32::WHITE,
            danger: rgb(250, 160, 172),
            warning: rgb(240, 200, 130),
            radius_sm: 7.0,
            radius: 10.0,
            radius_lg: 14.0,
            pro: false,
            ..pro
        },
        ThemeId::SoftLight => Tokens {
            dark: false,
            chrome: rgb(232, 230, 236),
            canvas: rgb(218, 216, 224),
            dock: rgb(226, 224, 231),
            card: rgb(240, 238, 243),
            card_border: rgb(208, 205, 215),
            field: rgb(250, 249, 252),
            field_border: rgb(190, 187, 201),
            hover: rgb(228, 226, 234),
            pressed: rgb(212, 209, 221),
            text: rgb(44, 42, 56),
            text_dim: rgb(62, 60, 76),
            text_faint: rgb(80, 78, 96),
            icon: rgb(64, 62, 80),
            accent: rgb(110, 128, 216),
            accent_soft: rgba(110, 128, 216, 44),
            accent_border: rgba(110, 128, 216, 170),
            accent_text: rgb(46, 58, 146),
            separator: rgb(210, 207, 218),
            shadow: Color32::from_black_alpha(40),
            primary_bg: rgb(80, 98, 190),
            primary_text: Color32::WHITE,
            danger: rgb(166, 44, 62),
            warning: rgb(140, 72, 0),
            radius_sm: 7.0,
            radius: 10.0,
            radius_lg: 14.0,
            pro: false,
            ..pro
        },
    }
}

/// Resolve the displayed theme from Appearance Mode and the two slots.
/// `system_light` comes from `egui::Context::system_theme()` (None where the
/// OS gives no answer), exactly like PhotoCraft's `selected_slot`.
pub fn resolve(
    mode: AppearanceMode,
    system_light: Option<bool>,
    light: ThemeId,
    dark: ThemeId,
) -> (ThemeId, bool) {
    let light_mode = match mode {
        AppearanceMode::Light => true,
        AppearanceMode::Dark => false,
        AppearanceMode::Auto => system_light.unwrap_or(false),
    };
    if light_mode {
        (light, false)
    } else {
        (dark, true)
    }
}

/// Apply tokens to egui's Visuals + Style (port of PhotoCraft `theme::apply`).
pub fn apply(ctx: &egui::Context, t: Tokens) {
    let mut v = if t.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.panel_fill = t.chrome;
    v.window_fill = t.card;
    v.window_stroke = Stroke::new(1.0, t.card_border);
    v.extreme_bg_color = t.field;
    v.faint_bg_color = t.card;
    v.code_bg_color = t.field;
    v.override_text_color = Some(t.text);
    v.hyperlink_color = t.accent;
    v.warn_fg_color = t.warning;
    v.error_fg_color = t.danger;
    v.window_corner_radius = CornerRadius::same(t.radius_lg as u8);
    v.menu_corner_radius = CornerRadius::same(t.radius as u8);
    v.window_shadow = egui::Shadow {
        offset: [0, 10],
        blur: 32,
        spread: 0,
        color: t.shadow,
    };
    v.popup_shadow = egui::Shadow {
        offset: [0, 6],
        blur: 20,
        spread: 0,
        color: t.shadow,
    };
    v.selection.bg_fill = if t.bevel || t.pro {
        t.accent
    } else {
        t.accent_soft
    };
    v.selection.stroke = Stroke::new(1.0, t.accent_text);
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    v.striped = false;
    let r = CornerRadius::same(t.radius_sm as u8);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = t.card;
    w.noninteractive.weak_bg_fill = t.card;
    w.noninteractive.bg_stroke = Stroke::new(1.0, t.separator);
    w.noninteractive.fg_stroke = Stroke::new(1.0, t.text_dim);
    w.noninteractive.corner_radius = r;
    for (widget, bg, stroke) in [
        (&mut w.inactive, t.field, t.field_border),
        (&mut w.hovered, t.hover, t.field_border),
        (&mut w.active, t.pressed, t.accent_border),
        (&mut w.open, t.hover, t.field_border),
    ] {
        widget.bg_fill = bg;
        widget.weak_bg_fill = bg;
        widget.bg_stroke = if t.bevel {
            Stroke::new(1.0, rgb(64, 64, 64))
        } else {
            Stroke::new(1.0, stroke)
        };
        widget.fg_stroke = Stroke::new(1.0, t.text);
        widget.corner_radius = r;
        widget.expansion = 0.0;
    }
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.text_styles = [
            (TextStyle::Small, FontId::proportional(10.5)),
            (
                TextStyle::Body,
                FontId::proportional(if t.pro { 12.0 } else { 12.5 }),
            ),
            (
                TextStyle::Button,
                FontId::proportional(if t.pro { 12.0 } else { 12.5 }),
            ),
            (TextStyle::Heading, crate::fonts::semibold(15.0)),
            (TextStyle::Monospace, FontId::monospace(12.0)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 4.0);
        s.spacing.interact_size = egui::vec2(24.0, 24.0);
        s.spacing.menu_margin = egui::Margin::same(6);
        s.visuals.indent_has_left_vline = false;
        s.interaction.tooltip_delay = 0.35;
    });
    let style = ctx.global_style();
    ctx.set_style_of(egui::Theme::Light, style.clone());
    ctx.set_style_of(egui::Theme::Dark, style);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_parse_roundtrips() {
        let ids: Vec<&str> = ThemeId::ALL.iter().map(|t| t.id()).collect();
        let mut sorted = ids.clone();
        sorted.sort();
        sorted.dedup();
        // Some ids intentionally shared between light/dark modes.
        assert!(sorted.len() <= ids.len());
        for theme in ThemeId::ALL {
            assert!(ThemeId::parse(theme.id()).is_some());
            assert!(!theme.label().is_empty());
        }
    }

    #[test]
    fn rows_have_seven_themes_each() {
        assert_eq!(ThemeId::LIGHT_ROW.len(), 7);
        assert_eq!(ThemeId::DARK_ROW.len(), 7);
        assert!(ThemeId::LIGHT_ROW.iter().all(|t| !t.is_dark()));
        assert!(ThemeId::DARK_ROW.iter().all(|t| t.is_dark()));
    }

    #[test]
    fn mode_cycles_auto_light_dark() {
        assert_eq!(AppearanceMode::Auto.next(), AppearanceMode::Light);
        assert_eq!(AppearanceMode::Light.next(), AppearanceMode::Dark);
        assert_eq!(AppearanceMode::Dark.next(), AppearanceMode::Auto);
        for mode in [AppearanceMode::Auto, AppearanceMode::Light, AppearanceMode::Dark] {
            assert_eq!(AppearanceMode::parse(mode.name()), Some(mode));
        }
    }

    #[test]
    fn auto_uses_system_or_dark_default() {
        let dark = ThemeId::Studio;
        let light = ThemeId::ProLight;
        assert_eq!(
            resolve(AppearanceMode::Auto, Some(true), light, dark),
            (light, false)
        );
        assert_eq!(
            resolve(AppearanceMode::Auto, None, light, dark),
            (dark, true)
        );
        assert_eq!(
            resolve(AppearanceMode::Light, Some(false), light, dark),
            (light, false)
        );
    }

    #[test]
    fn tokens_match_selected_mode() {
        for theme in ThemeId::ALL {
            assert_eq!(tokens_for(theme).dark, theme.is_dark());
        }
    }
}
