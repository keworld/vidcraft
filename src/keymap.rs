//! Keyboard shortcut mechanism, modelled on PhotoCraft's craft-keymap:
//! one command catalog (the action table), chord notation, user overrides and
//! a matcher that consumes the most specific key before any widget sees it.
//!
//! Single source of truth: commands and their default keys come from
//! [`crate::actions::ACTIONS`]; user changes live in `shortcuts/<action id>`
//! settings (an empty value disables a default binding).

use crate::actions;
use crate::settings::Settings;

/// Longest accepted chord text (bounds the parser work).
pub const MAX_CHORD_TEXT: usize = 72;
/// Most alternates one command may have (`F;F11;Alt+Return` is three).
pub const MAX_CHORDS: usize = 8;

/// One key press: modifiers plus the key itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub modifiers: egui::Modifiers,
    pub key: egui::Key,
}

impl Chord {
    /// Number of held modifiers, used to prefer `Shift+J` over `J`.
    fn specificity(&self) -> u8 {
        u8::from(self.modifiers.alt)
            + u8::from(self.modifiers.ctrl)
            + u8::from(self.modifiers.shift)
            + u8::from(self.modifiers.mac_cmd)
    }
}

/// Parse `Ctrl+Shift+N` style text; several alternates are `;` separated.
/// Returns None for empty segments, more than [`MAX_CHORDS`] chords, or a
/// segment that is not `modifiers... + one key`.
pub fn parse(spec: &str) -> Option<Vec<Chord>> {
    if spec.len() > MAX_CHORD_TEXT {
        return None;
    }
    let mut chords = Vec::new();
    for segment in spec.split(';') {
        let segment = segment.trim();
        if segment.is_empty() || chords.len() >= MAX_CHORDS {
            return None;
        }
        chords.push(parse_chord(segment)?);
    }
    Some(chords)
}

fn parse_chord(segment: &str) -> Option<Chord> {
    let mut modifiers = egui::Modifiers::NONE;
    let mut key = None;
    for token in segment.split('+') {
        let token = token.trim();
        if token.is_empty() {
            return None;
        }
        match token.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => {
                modifiers.ctrl = true;
                modifiers.command = true;
            }
            "alt" | "option" => modifiers.alt = true,
            "shift" => modifiers.shift = true,
            "meta" | "cmd" | "command" | "super" | "win" => {
                modifiers.mac_cmd = true;
                modifiers.command = true;
            }
            _ if key.is_none() => key = Some(normalise_key(token)?),
            // A second non-modifier token is not a chord.
            _ => return None,
        }
    }
    Some(Chord {
        modifiers,
        key: key?,
    })
}

/// Canonical egui key name from a user token (`esc`, `return`, `o`, `f11`).
fn normalise_key(token: &str) -> Option<egui::Key> {
    let lower = token.to_ascii_lowercase();
    let name = match lower.as_str() {
        "esc" => "Escape",
        "return" => "Enter",
        "spacebar" => "Space",
        "del" => "Delete",
        "arrowleft" | "left" => "Left",
        "arrowright" | "right" => "Right",
        "arrowup" | "up" => "Up",
        "arrowdown" | "down" => "Down",
        "plus" => "Plus",
        "minus" => "Minus",
        "comma" => "Comma",
        "period" => "Period",
        _ if token.len() == 1 => return egui::Key::from_name(&token.to_ascii_uppercase()),
        _ => token,
    };
    egui::Key::from_name(name)
}

/// Canonical text form (accepted by [`parse`] again).
pub fn format(chord: &Chord) -> String {
    let mut parts = Vec::new();
    if chord.modifiers.ctrl {
        parts.push("Ctrl".to_string());
    }
    if chord.modifiers.alt {
        parts.push("Alt".to_string());
    }
    if chord.modifiers.shift {
        parts.push("Shift".to_string());
    }
    if chord.modifiers.mac_cmd {
        parts.push("Meta".to_string());
    }
    parts.push(chord.key.name().to_string());
    parts.join("+")
}

/// Every command with its effective chords: the action table's defaults plus
/// the user overrides. Actions without a default can still be bound; an empty
/// override disables a default.
pub fn bindings(settings: &Settings) -> Vec<(String, Vec<Chord>)> {
    actions::ACTIONS
        .iter()
        .filter_map(|action| {
            let chords = match settings.get(&format!("shortcuts/{}", action.id)) {
                Some(spec) if spec.trim().is_empty() => return None,
                Some(spec) => parse(spec).or_else(|| action.shortcut.and_then(parse)),
                None => action.shortcut.and_then(parse),
            }?;
            Some((action.id.to_string(), chords))
        })
        .collect()
}

/// Duplicate chords across commands: `<id-a> <-> <id-b>: <chord>`.
pub fn conflicts(bindings: &[(String, Vec<Chord>)]) -> Vec<String> {
    let mut seen: std::collections::HashMap<String, &str> = std::collections::HashMap::new();
    let mut found = Vec::new();
    for (id, chords) in bindings {
        for chord in chords {
            let text = format(chord);
            match seen.get(&text) {
                Some(other) if *other != id => {
                    found.push(format!("{other} <-> {id}: {text}"));
                }
                Some(_) => {}
                None => {
                    seen.insert(text, id);
                }
            }
        }
    }
    found
}

/// Consume at most one bound chord (most specific first) and return its
/// command id. Called once per frame before widgets, so a widget never sees a
/// key already used by a global command. Typing owns the keys: only a focused
/// text edit blocks shortcuts.
pub fn take_shortcut(
    ctx: &egui::Context,
    settings: &Settings,
    blocked: bool,
) -> Option<String> {
    if blocked || ctx.text_edit_focused() {
        return None;
    }
    let mut candidates: Vec<(String, Chord)> = bindings(settings)
        .into_iter()
        .flat_map(|(id, chords)| chords.into_iter().map(move |chord| (id.clone(), chord)))
        .collect();
    // More specific first: Shift+J must win over J.
    candidates.sort_by_key(|(_, chord)| std::cmp::Reverse(chord.specificity()));
    for (id, chord) in candidates {
        if ctx.input_mut(|input| input.consume_key(chord.modifiers, chord.key)) {
            return Some(id);
        }
    }
    None
}

/// Whether a key is a modifier itself (`Ctrl`, `Shift`, ...): egui reports the
/// physical modifier keys as key presses, but they are part of the chord being
/// recorded, never its key.
pub fn is_modifier_key(key: egui::Key) -> bool {
    matches!(
        key,
        egui::Key::ShiftLeft
            | egui::Key::ShiftRight
            | egui::Key::ControlLeft
            | egui::Key::ControlRight
            | egui::Key::AltLeft
            | egui::Key::AltRight
            | egui::Key::SuperLeft
            | egui::Key::SuperRight
    )
}

/// The chord pressed this frame as a spec string (for the recorder UI); an
/// empty string means Escape cancelled it.
pub fn capture(ctx: &egui::Context) -> Option<String> {
    ctx.input(|input| {
        for event in &input.events {
            let egui::Event::Key {
                key,
                modifiers,
                pressed: true,
                ..
            } = event
            else {
                continue;
            };
            if *key == egui::Key::Escape {
                return Some(String::new());
            }
            // Ctrl alone is not a chord: wait for the real key.
            if is_modifier_key(*key) {
                continue;
            }
            return Some(format(&Chord {
                modifiers: *modifiers,
                key: *key,
            }));
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_parse_and_roundtrip() {
        for spec in ["Ctrl+O", "Space", "F11", "Ctrl+Shift+M", "Alt+Return"] {
            let chords = parse(spec).unwrap();
            assert_eq!(chords.len(), 1, "{spec}");
            // Text is canonical (Return shows as Enter) and parses back to
            // the same chord.
            assert_eq!(parse(&format(&chords[0])), Some(chords.clone()), "{spec}");
        }
        assert_eq!(format(&parse("Ctrl+O").unwrap()[0]), "Ctrl+O");
        // Several alternates; Return is egui's Enter.
        let chords = parse("F;F11;Alt+Return").unwrap();
        assert_eq!(chords.len(), 3);
        assert_eq!(format(&chords[2]), "Alt+Enter");
        // Punctuation and lower case are normalised.
        assert_eq!(format(&parse(",").unwrap()[0]), "Comma");
        assert_eq!(format(&parse("ctrl+s").unwrap()[0]), "Ctrl+S");
        assert_eq!(format(&parse("esc").unwrap()[0]), "Escape");
    }

    #[test]
    fn parse_rejects_malformed_or_huge_specs() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("Ctrl+"), None);
        assert_eq!(parse("A;;B"), None);
        assert_eq!(parse("Ctrl+O+P"), None);
        assert_eq!(parse("NotAKey"), None);
        assert_eq!(parse(&"A;".repeat(MAX_CHORDS + 1)), None);
        assert_eq!(parse(&"Ctrl+".repeat(MAX_CHORD_TEXT)), None);
    }

    #[test]
    fn bindings_come_from_the_action_table_and_overrides() {
        let mut settings = Settings::with_defaults();
        let defaults = bindings(&settings);
        let lookup = |bindings: &[(String, Vec<Chord>)], id: &str| {
            bindings.iter().find(|(key, _)| key == id).map(|(_, chords)| chords.clone())
        };
        assert_eq!(lookup(&defaults, "playback.playPause"), parse("Space"));
        assert_eq!(lookup(&defaults, "video.fullscreen"), parse("F;F11;Alt+Return"));
        // Save Playlist has no default: an override binds it anyway.
        assert!(lookup(&defaults, "file.savePlaylist").is_none());
        settings.set("shortcuts/file.savePlaylist", "Ctrl+S");
        assert_eq!(
            lookup(&bindings(&settings), "file.savePlaylist"),
            parse("Ctrl+S")
        );
        // An empty override disables a default.
        settings.set("shortcuts/playback.playPause", "");
        assert!(lookup(&bindings(&settings), "playback.playPause").is_none());
    }

    #[test]
    fn conflicts_report_duplicate_chords() {
        let bindings = vec![
            ("a".to_string(), parse("Ctrl+O").unwrap()),
            ("b".to_string(), parse("Ctrl+O").unwrap()),
            ("c".to_string(), parse("F11").unwrap()),
        ];
        assert_eq!(conflicts(&bindings), vec!["a <-> b: Ctrl+O"]);
        assert!(conflicts(&bindings[..1]).is_empty());
    }

    #[test]
    fn the_most_specific_chord_is_consumed_first() {
        let ctx = egui::Context::default();
        let mut settings = Settings::with_defaults();
        settings.set("shortcuts/subtitle.next", "J");
        settings.set("shortcuts/subtitle.previous", "Shift+J");
        let mut taken = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::J,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::SHIFT,
                }],
                ..egui::RawInput::default()
            },
            |ui| {
                taken = take_shortcut(ui.ctx(), &settings, false);
            },
        );
        output.textures_delta.clear();
        assert_eq!(taken.as_deref(), Some("subtitle.previous"));
    }

    #[test]
    fn an_override_binds_an_action_that_had_no_default() {
        let ctx = egui::Context::default();
        let mut settings = Settings::with_defaults();
        settings.set("shortcuts/file.savePlaylist", "Ctrl+S");
        let mut taken = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::S,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers {
                        ctrl: true,
                        command: true,
                        ..Default::default()
                    },
                }],
                ..egui::RawInput::default()
            },
            |ui| {
                taken = take_shortcut(ui.ctx(), &settings, false);
            },
        );
        output.textures_delta.clear();
        assert_eq!(taken.as_deref(), Some("file.savePlaylist"));
    }

    #[test]
    fn only_text_input_owns_the_keys() {
        let ctx = egui::Context::default();
        let settings = Settings::with_defaults();
        let space = egui::Event::Key {
            key: egui::Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        // A focused button (any widget) must NOT silence shortcuts.
        for _ in 0..2 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.button("button").request_focus();
            });
            output.textures_delta.clear();
        }
        assert!(ctx.memory(|memory| memory.focused()).is_some());
        let mut taken = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![space.clone()],
                ..egui::RawInput::default()
            },
            |ui| {
                ui.button("button").request_focus();
                taken = take_shortcut(ui.ctx(), &settings, false);
            },
        );
        output.textures_delta.clear();
        assert_eq!(taken.as_deref(), Some("playback.playPause"));
        // A focused text edit does own them (typing).
        for _ in 0..2 {
            let mut text = String::new();
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.add(egui::TextEdit::singleline(&mut text)).request_focus();
            });
            output.textures_delta.clear();
        }
        assert!(ctx.text_edit_focused());
        let mut taken = None;
        let mut text = String::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![space],
                ..egui::RawInput::default()
            },
            |ui| {
                ui.add(egui::TextEdit::singleline(&mut text)).request_focus();
                taken = take_shortcut(ui.ctx(), &settings, false);
            },
        );
        output.textures_delta.clear();
        assert_eq!(taken, None, "typing must not trigger shortcuts");
    }

    #[test]
    fn capture_reads_the_pressed_chord() {
        let ctx = egui::Context::default();
        let mut captured = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::S,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers {
                        ctrl: true,
                        command: true,
                        ..Default::default()
                    },
                }],
                ..egui::RawInput::default()
            },
            |ui| {
                captured = capture(ui.ctx());
            },
        );
        output.textures_delta.clear();
        assert_eq!(captured.as_deref(), Some("Ctrl+S"));
    }

    #[test]
    fn capture_ignores_a_modifier_pressed_alone() {
        // egui reports the physical Ctrl key as a key press: recording
        // Ctrl+F must not end on Ctrl.
        let ctx = egui::Context::default();
        let ctrl = egui::Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        };
        let mut captured = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![
                    egui::Event::Key {
                        key: egui::Key::ControlLeft,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: ctrl,
                    },
                    egui::Event::Key {
                        key: egui::Key::F,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: ctrl,
                    },
                ],
                ..egui::RawInput::default()
            },
            |ui| {
                captured = capture(ui.ctx());
            },
        );
        output.textures_delta.clear();
        assert_eq!(captured.as_deref(), Some("Ctrl+F"));
    }
}
