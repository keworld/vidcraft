//! Tests for `src/keymap`.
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
        bindings
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, chords)| chords.clone())
    };
    assert_eq!(lookup(&defaults, "playback.playPause"), parse("Space"));
    assert_eq!(
        lookup(&defaults, "video.fullscreen"),
        parse("F;F11;Alt+Return")
    );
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
fn effective_spec_prefers_the_override_and_can_disable_it() {
    let mut settings = Settings::with_defaults();
    let minimal = actions::metadata("view.minimalMode").unwrap();
    assert_eq!(effective_spec(&settings, minimal), "Ctrl+Shift+M");
    settings.set("shortcuts/view.minimalMode", "Ctrl+Shift+N");
    assert_eq!(effective_spec(&settings, minimal), "Ctrl+Shift+N");
    settings.set("shortcuts/view.minimalMode", "");
    assert_eq!(effective_spec(&settings, minimal), "");
}

#[test]
fn a_toggle_shortcut_flips_the_checkable_instead_of_setting_it() {
    let mut settings = Settings::with_defaults();
    let mut state = actions::CheckableState::new();
    // Not a toggle: the shortcut always turns the action on (the old
    // one-way behavior).
    assert!(dispatch_value(&settings, &state, "view.minimalMode"));
    actions::dispatch("view.minimalMode", &mut state, true);
    assert!(dispatch_value(&settings, &state, "view.minimalMode"));
    // Toggle: the shortcut flips whatever the state is now.
    set_toggle(&mut settings, "view.minimalMode", true);
    assert!(toggle_enabled(&settings, "view.minimalMode"));
    assert!(!dispatch_value(&settings, &state, "view.minimalMode"));
    actions::dispatch("view.minimalMode", &mut state, false);
    assert!(dispatch_value(&settings, &state, "view.minimalMode"));
    // Non-checkable actions are commands: the value is irrelevant.
    assert!(dispatch_value(&settings, &state, "playback.playPause"));
    // Clearing the flag restores the one-way behavior.
    set_toggle(&mut settings, "view.minimalMode", false);
    assert!(!toggle_enabled(&settings, "view.minimalMode"));
    assert!(dispatch_value(&settings, &state, "view.minimalMode"));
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
            ui.add(egui::TextEdit::singleline(&mut text))
                .request_focus();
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
            ui.add(egui::TextEdit::singleline(&mut text))
                .request_focus();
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
