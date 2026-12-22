//! UI state registry (port of `UiStateModel`): every UI/view state value is
//! declared once with a type, a default and the settings key backing it.
//!
//! `--reset-ui` / `PV_RESET_UI` resets only these values, never the whole
//! configuration. Values are written back to the settings store when they
//! change (throttled by the app) and at shutdown.

use std::collections::BTreeMap;

use crate::settings::{keys, Settings};

/// Type of one registry item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiKind {
    Bool,
    Int,
    Double,
    Text,
    Point,
}

/// A typed UI state value.
#[derive(Debug, Clone, PartialEq)]
pub enum UiValue {
    Bool(bool),
    Int(i64),
    Double(f64),
    Text(String),
    Point(i32, i32),
}

impl UiValue {
    pub fn as_bool(&self) -> bool {
        matches!(self, UiValue::Bool(true))
    }

    pub fn as_int(&self) -> i64 {
        match self {
            UiValue::Int(value) => *value,
            UiValue::Double(value) => *value as i64,
            UiValue::Bool(value) => i64::from(*value),
            _ => 0,
        }
    }

    pub fn as_double(&self) -> f64 {
        match self {
            UiValue::Double(value) => *value,
            UiValue::Int(value) => *value as f64,
            _ => 0.0,
        }
    }

    pub fn as_text(&self) -> &str {
        match self {
            UiValue::Text(value) => value,
            _ => "",
        }
    }

    pub fn as_point(&self) -> (i32, i32) {
        match self {
            UiValue::Point(x, y) => (*x, *y),
            _ => (-1, -1),
        }
    }
}

/// One registry entry: id, type, default (encoded like a setting value) and
/// the settings key it is stored under.
#[derive(Debug, Clone, Copy)]
pub struct UiItem {
    pub id: &'static str,
    pub kind: UiKind,
    pub default: &'static str,
    pub key: &'static str,
}

const fn bool_item(id: &'static str, default: bool, key: &'static str) -> UiItem {
    UiItem {
        id,
        kind: UiKind::Bool,
        default: if default { "true" } else { "false" },
        key,
    }
}

const fn int_item(id: &'static str, default: &'static str, key: &'static str) -> UiItem {
    UiItem {
        id,
        kind: UiKind::Int,
        default,
        key,
    }
}

const fn text_item(id: &'static str, default: &'static str, key: &'static str) -> UiItem {
    UiItem {
        id,
        kind: UiKind::Text,
        default,
        key,
    }
}

// Canonical ids (UiStateModel.h).
pub const TOOLBARS_VISIBLE: &str = "view.toolbarsVisible";
pub const PLAYLIST_VISIBLE: &str = "view.playlistVisible";
pub const MENU_BAR_VISIBLE: &str = "view.menuBarVisible";
pub const MINIMAL_MODE: &str = "view.minimalMode";
pub const FULLSCREEN: &str = "view.fullscreen";
pub const ALWAYS_ON_TOP: &str = "view.alwaysOnTop";
pub const PANSCAN: &str = "view.panscan";
pub const CONTROL_PANEL_PLACEMENT: &str = "view.controlPanelPlacement";
pub const CONTROL_PANEL_ADVANCED: &str = "view.controlPanelAdvanced";
pub const SHOW_REMAINING: &str = "view.showRemaining";
pub const REPEAT_MODE: &str = "playlist.repeatMode";
pub const SHUFFLE: &str = "playlist.shuffle";
pub const STOP_AFTER_CURRENT: &str = "playlist.stopAfterCurrent";
pub const VOLUME: &str = "player.volume";
pub const MUTE: &str = "player.mute";
pub const SPEED: &str = "player.speed";
pub const PANEL_POSITION: &str = "view.panelPosition";

/// The registry, in the source's order.
pub const ITEMS: &[UiItem] = &[
    bool_item(TOOLBARS_VISIBLE, true, "ui/toolbarsVisible"),
    bool_item(PLAYLIST_VISIBLE, true, "ui/playlistVisible"),
    bool_item(MENU_BAR_VISIBLE, true, "ui/menuBarVisible"),
    bool_item(MINIMAL_MODE, false, "ui/minimalMode"),
    bool_item(FULLSCREEN, false, "ui/fullscreen"),
    bool_item(ALWAYS_ON_TOP, false, "ui/alwaysOnTop"),
    bool_item(PANSCAN, false, "view/panscan"),
    text_item(CONTROL_PANEL_PLACEMENT, "auto", keys::CONTROLS_PLACEMENT),
    bool_item(CONTROL_PANEL_ADVANCED, false, keys::CONTROLS_ADVANCED_VISIBLE),
    bool_item(SHOW_REMAINING, true, keys::CONTROLS_SHOW_REMAINING),
    int_item(REPEAT_MODE, "0", keys::PLAYLIST_REPEAT_MODE),
    bool_item(SHUFFLE, false, keys::PLAYLIST_SHUFFLE),
    int_item(VOLUME, "100", "volume"),
    bool_item(MUTE, false, "mute"),
    UiItem {
        id: SPEED,
        kind: UiKind::Double,
        default: "1.0",
        key: "speed",
    },
    bool_item(STOP_AFTER_CURRENT, false, keys::PLAYLIST_STOP_AFTER_CURRENT),
    // (-1, -1) means unset: the overlay uses its default position.
    UiItem {
        id: PANEL_POSITION,
        kind: UiKind::Point,
        default: "-1,-1",
        key: keys::CONTROLS_OVERLAY_POS,
    },
];

/// Registry entry for an id.
pub fn item(id: &str) -> Option<&'static UiItem> {
    ITEMS.iter().find(|item| item.id == id)
}

fn decode(kind: UiKind, raw: &str) -> Option<UiValue> {
    let raw = raw.trim();
    match kind {
        UiKind::Bool => match raw.to_ascii_lowercase().as_str() {
            "true" | "1" => Some(UiValue::Bool(true)),
            "false" | "0" => Some(UiValue::Bool(false)),
            _ => None,
        },
        UiKind::Int => raw.parse().ok().map(UiValue::Int),
        UiKind::Double => raw.parse().ok().map(UiValue::Double),
        UiKind::Text => Some(UiValue::Text(raw.to_string())),
        UiKind::Point => {
            let (x, y) = raw.split_once(',')?;
            Some(UiValue::Point(x.trim().parse().ok()?, y.trim().parse().ok()?))
        }
    }
}

fn encode(value: &UiValue) -> String {
    match value {
        UiValue::Bool(value) => value.to_string(),
        UiValue::Int(value) => value.to_string(),
        UiValue::Double(value) => value.to_string(),
        UiValue::Text(value) => value.clone(),
        UiValue::Point(x, y) => format!("{x},{y}"),
    }
}

fn convert(kind: UiKind, value: UiValue) -> UiValue {
    match kind {
        UiKind::Bool => UiValue::Bool(value.as_bool()),
        UiKind::Int => UiValue::Int(value.as_int()),
        UiKind::Double => UiValue::Double(value.as_double()),
        UiKind::Text => UiValue::Text(match value {
            UiValue::Text(text) => text,
            other => encode(&other),
        }),
        UiKind::Point => {
            let (x, y) = value.as_point();
            UiValue::Point(x, y)
        }
    }
}

/// Loaded UI state values with their registry metadata.
#[derive(Debug, Clone, Default)]
pub struct UiState {
    values: BTreeMap<&'static str, UiValue>,
}

impl UiState {
    /// Load every registry value from the settings store (defaults when a key
    /// is missing or invalid).
    pub fn load(settings: &Settings) -> Self {
        let mut values = BTreeMap::new();
        for item in ITEMS {
            let raw = settings.get(item.key).unwrap_or(item.default);
            let value = decode(item.kind, raw)
                .or_else(|| decode(item.kind, item.default))
                .unwrap_or(UiValue::Bool(false));
            values.insert(item.id, value);
        }
        Self { values }
    }

    pub fn bool(&self, id: &str) -> bool {
        self.values.get(id).is_some_and(UiValue::as_bool)
    }

    pub fn int(&self, id: &str) -> i64 {
        self.values.get(id).map_or(0, UiValue::as_int)
    }

    pub fn double(&self, id: &str) -> f64 {
        self.values.get(id).map_or(0.0, UiValue::as_double)
    }

    pub fn text(&self, id: &str) -> &str {
        self.values.get(id).map_or("", UiValue::as_text)
    }

    /// Set a value (converted to the item's type). Returns whether it changed.
    pub fn set(&mut self, id: &str, value: UiValue) -> bool {
        let Some(item) = item(id) else {
            return false;
        };
        let converted = convert(item.kind, value);
        if self.values.get(id) == Some(&converted) {
            return false;
        }
        self.values.insert(item.id, converted);
        true
    }

    /// Reset every registry value to its default (`--reset-ui`). Returns
    /// whether anything changed.
    pub fn reset_ui(&mut self) -> bool {
        let mut changed = false;
        for item in ITEMS {
            let Some(default) = decode(item.kind, item.default) else {
                continue;
            };
            if self.values.get(item.id) != Some(&default) {
                self.values.insert(item.id, default);
                changed = true;
            }
        }
        changed
    }

    /// Write every value back to its settings key. Returns whether the
    /// settings changed (the caller saves the file).
    pub fn save(&self, settings: &mut Settings) -> bool {
        let mut changed = false;
        for item in ITEMS {
            let Some(value) = self.values.get(item.id) else {
                continue;
            };
            let encoded = encode(value);
            if settings.get(item.key) != Some(encoded.as_str()) {
                settings.set(item.key, encoded);
                changed = true;
            }
        }
        changed
    }

    /// A chrome id is visible only when its preference is on and neither
    /// Minimal Mode nor Fullscreen is active.
    pub fn effective_visible(&self, id: &str) -> bool {
        let is_chrome = matches!(
            id,
            TOOLBARS_VISIBLE | PLAYLIST_VISIBLE | MENU_BAR_VISIBLE
        );
        if !is_chrome {
            return self.bool(id);
        }
        self.bool(id) && !self.bool(MINIMAL_MODE) && !self.bool(FULLSCREEN)
    }
}

/// Per-toolbar visibility preference (default true), stored under
/// `ui/toolbar/<id>/visible`.
pub fn toolbar_preference(settings: &Settings, toolbar_id: &str) -> bool {
    settings
        .get_bool(&format!("ui/toolbar/{toolbar_id}/visible"))
        .unwrap_or(true)
}

/// Store a per-toolbar visibility preference.
pub fn set_toolbar_preference(settings: &mut Settings, toolbar_id: &str, visible: bool) {
    settings.set(&format!("ui/toolbar/{toolbar_id}/visible"), visible);
}

#[cfg(test)]
#[path = "tests/ui_state.rs"]
mod tests;
