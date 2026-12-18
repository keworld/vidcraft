//! Key-spec parse/format, default bindings, user overrides and conflict
//! detection (port of ShortcutMap + AppSettings key "shortcuts/%1").

use std::collections::{BTreeSet, HashMap};

use crate::actions;
use crate::settings::Settings;

/// A single key sequence (e.g. `Ctrl+O`, `F11`, `Space`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeySpec {
    /// Normalised modifier names (Ctrl, Alt, Shift, Meta), sorted.
    pub modifiers: Vec<String>,
    /// Normalised key name.
    pub key: String,
}

fn normalise_modifier(token: &str) -> String {
    match token.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => "Ctrl".to_string(),
        "alt" => "Alt".to_string(),
        "shift" => "Shift".to_string(),
        "meta" | "cmd" => "Meta".to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        }
    }
}

fn normalise_key(token: &str) -> String {
    let lower = token.to_ascii_lowercase();
    match lower.as_str() {
        "space" | "spacebar" => "Space".to_string(),
        "esc" | "escape" => "Escape".to_string(),
        "return" | "enter" => "Return".to_string(),
        "left" => "Left".to_string(),
        "right" => "Right".to_string(),
        "up" => "Up".to_string(),
        "down" => "Down".to_string(),
        _ => {
            if token.len() == 1 && token.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
                token.to_ascii_uppercase()
            } else if token.starts_with('F') || token.starts_with('f') {
                format!("F{}", token.trim_start_matches(['F', 'f']))
            } else {
                token.to_string()
            }
        }
    }
}

/// Parse a Qt-style spec. Multiple sequences are separated by `;`
/// (e.g. `F;F11;Alt+Return`). Returns None when a segment is empty.
pub fn parse(spec: &str) -> Option<Vec<KeySpec>> {
    let mut result = Vec::new();
    for segment in spec.split(';') {
        let segment = segment.trim();
        if segment.is_empty() {
            return None;
        }
        let mut modifiers = BTreeSet::new();
        let mut key = None;
        for token in segment.split('+') {
            let token = token.trim();
            if token.is_empty() {
                return None;
            }
            let lower = token.to_ascii_lowercase();
            if matches!(lower.as_str(), "ctrl" | "control" | "alt" | "shift" | "meta" | "cmd") {
                modifiers.insert(normalise_modifier(token));
            } else if key.is_none() {
                key = Some(normalise_key(token));
            } else {
                return None;
            }
        }
        result.push(KeySpec {
            modifiers: modifiers.into_iter().collect(),
            key: key?,
        });
    }
    Some(result)
}

/// Format a single key spec back to the Qt-style form.
pub fn format(spec: &KeySpec) -> String {
    let mut parts = spec.modifiers.clone();
    parts.push(spec.key.clone());
    parts.join("+")
}

/// Default bindings from the action metadata table.
pub fn default_bindings() -> Vec<(String, Vec<KeySpec>)> {
    actions::ACTIONS
        .iter()
        .filter_map(|action| {
            action.shortcut.and_then(|spec| {
                parse(spec).map(|keys| (action.id.to_string(), keys))
            })
        })
        .collect()
}

/// Resolve bindings from the action table (the single source of truth) plus
/// the user overrides in `settings.get("shortcuts/<action id>")`.
///
/// Every action participates, not just the ones with a default: an override
/// gives a shortcut to an action that had none. An empty override disables a
/// default binding.
pub fn bindings_with_overrides(settings: &Settings) -> Vec<(String, Vec<KeySpec>)> {
    actions::ACTIONS
        .iter()
        .filter_map(|action| {
            let override_spec = settings.get(&format!("shortcuts/{}", action.id));
            let keys = match override_spec {
                Some(spec) if spec.trim().is_empty() => return None,
                Some(spec) => parse(spec).or_else(|| action.shortcut.and_then(parse)),
                None => action.shortcut.and_then(parse),
            }?;
            Some((action.id.to_string(), keys))
        })
        .collect()
}

/// Detect duplicate sequences across actions. A conflict is reported as
/// `<id-a> <-> <id-b>: <key spec>`.
pub fn conflicts(bindings: &[(String, Vec<KeySpec>)]) -> Vec<String> {
    let mut seen: HashMap<&KeySpec, &str> = HashMap::new();
    let mut found = Vec::new();
    for (id, keys) in bindings {
        for key in keys {
            if let Some(other) = seen.get(key) {
                if *other != id {
                    found.push(format!("{other} <-> {id}: {}", format(key)));
                }
            } else {
                seen.insert(key, id);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_single_and_multi_key_specs() {
        assert_eq!(
            parse("Ctrl+O"),
            Some(vec![KeySpec {
                modifiers: vec!["Ctrl".to_string()],
                key: "O".to_string(),
            }])
        );
        assert_eq!(
            parse("F;F11;Alt+Return"),
            Some(vec![
                KeySpec { modifiers: vec![], key: "F".to_string() },
                KeySpec { modifiers: vec![], key: "F11".to_string() },
                KeySpec {
                    modifiers: vec!["Alt".to_string()],
                    key: "Return".to_string(),
                },
            ])
        );
        assert_eq!(
            parse("Space"),
            Some(vec![KeySpec { modifiers: vec![], key: "Space".to_string() }])
        );
    }

    #[test]
    fn parse_rejects_empty_segments_and_multiple_keys() {
        assert_eq!(parse("Ctrl+"), None);
        assert_eq!(parse("A;;B"), None);
        assert_eq!(parse("Ctrl+O+P"), None);
    }

    #[test]
    fn format_roundtrip() {
        for spec in ["Ctrl+O", "F11", "Space", "Ctrl+Shift+M"] {
            let keys = parse(spec).unwrap();
            assert_eq!(keys.len(), 1);
            assert_eq!(format(&keys[0]), spec);
        }
    }

    #[test]
    fn defaults_include_verified_source_bindings() {
        let bindings = default_bindings();
        let lookup = |id: &str| bindings.iter().find(|(key, _)| key == id).unwrap().1.clone();
        assert_eq!(lookup("file.openFile"), parse("Ctrl+O").unwrap());
        assert_eq!(lookup("file.openUrl"), parse("Ctrl+L").unwrap());
        assert_eq!(lookup("playback.playPause"), parse("Space").unwrap());
        assert_eq!(lookup("video.fullscreen"), parse("F;F11;Alt+Return").unwrap());
        assert_eq!(lookup("view.minimalMode"), parse("Ctrl+Shift+M").unwrap());
    }

    #[test]
    fn user_override_replaces_default() {
        let mut settings = Settings::with_defaults();
        settings.set("shortcuts/playback.playPause", "P");
        let bindings = bindings_with_overrides(&settings);
        let pause = bindings
            .iter()
            .find(|(id, _)| id == "playback.playPause")
            .unwrap();
        assert_eq!(pause.1, parse("P").unwrap());
    }

    #[test]
    fn overrides_also_bind_actions_without_a_default() {
        let mut settings = Settings::with_defaults();
        // Save Playlist has no default shortcut in the table.
        assert!(actions::metadata("file.savePlaylist")
            .unwrap()
            .shortcut
            .is_none());
        settings.set("shortcuts/file.savePlaylist", "Ctrl+S");
        let bindings = bindings_with_overrides(&settings);
        assert!(bindings
            .iter()
            .any(|(id, keys)| id == "file.savePlaylist" && keys == &parse("Ctrl+S").unwrap()));
        // An empty override removes a default binding.
        settings.set("shortcuts/playback.playPause", "");
        let bindings = bindings_with_overrides(&settings);
        assert!(!bindings.iter().any(|(id, _)| id == "playback.playPause"));
    }

    #[test]
    fn conflict_detection() {
        let bindings = vec![
            ("a".to_string(), parse("Ctrl+O").unwrap()),
            ("b".to_string(), parse("Ctrl+O").unwrap()),
            ("c".to_string(), parse("F11").unwrap()),
        ];
        let found = conflicts(&bindings);
        assert_eq!(found, vec!["a <-> b: Ctrl+O"]);
        assert!(conflicts(&bindings[..1]).is_empty());
    }
}
