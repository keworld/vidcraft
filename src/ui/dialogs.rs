//! egui dialogs: Preferences (port of `PreferencesDialog`) and the Keyboard
//! Shortcuts customization with conflict checking (port of `ShortcutMap`).

use egui;

use crate::actions;
use crate::settings::Settings;
use crate::shortcuts;
use crate::subtitle::SubtitlePrefs;
use crate::ui_state;

/// What an applied dialog asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DialogOutcome {
    /// Preferences were saved: re-apply the default speed to the player.
    pub preferences_applied: bool,
    /// The resume history was cleared from Preferences.
    pub resume_history_cleared: bool,
    /// Open this URL (Open URL dialog accepted).
    pub open_url: Option<String>,
    /// Storyboard decoder threads changed: apply now (reload the storyboard).
    pub storyboard_threads: Option<usize>,
}

/// Preferences draft, edited until OK.
#[derive(Debug, Clone)]
struct PreferencesDraft {
    default_speed: String,
    seek_step: i32,
    storyboard_threads: i32,
    show_previews: bool,
    resume_enabled: bool,
    clear_resume: bool,
    auto_scan: bool,
    scan_recursive: bool,
    subtitle: SubtitlePrefs,
}

impl PreferencesDraft {
    fn from_settings(settings: &Settings) -> Self {
        Self {
            default_speed: format!(
                "{:.2}",
                settings.get_f64("playback/defaultSpeed").unwrap_or(1.0)
            ),
            seek_step: settings.get_int("playback/seekStep").unwrap_or(5) as i32,
            storyboard_threads: settings
                .get_int("storyboard/threads")
                .unwrap_or(1)
                .clamp(1, crate::storyboard::generator::MAX_DECODE_THREADS as i64)
                as i32,
            show_previews: settings
                .get_bool("fileDialog/showPreviews")
                .unwrap_or(true),
            resume_enabled: settings
                .get_bool(crate::resume::ENABLED_KEY)
                .unwrap_or(true),
            clear_resume: false,
            auto_scan: settings.get_bool("autoScanFolder").unwrap_or(true),
            scan_recursive: settings.get_bool("scanRecursive").unwrap_or(false),
            subtitle: SubtitlePrefs::load(settings),
        }
    }
}

/// Dialog state kept by the app.
#[derive(Debug, Default)]
pub struct DialogsState {
    pub preferences_open: bool,
    preferences: Option<PreferencesDraft>,
    preferences_error: Option<String>,
    pub shortcuts_open: bool,
    /// Action id whose shortcut is being recorded.
    recording: Option<String>,
    shortcuts_error: Option<String>,
    open_url_open: bool,
    open_url_text: String,
    open_url_error: Option<String>,
    customize_toolbar_open: bool,
    about_open: bool,
    /// Window id generations, bumped on every opening. egui remembers a
    /// dragged position per window id, so a fresh id makes a dialog reopen
    /// centered instead of where it was dragged to last time.
    preferences_window: u64,
    shortcuts_window: u64,
    open_url_window: u64,
    customize_window: u64,
    about_window: u64,
}

impl DialogsState {
    /// Whether any app dialog window is currently open (used to keep the
    /// control panel visible while the user interacts with it).
    pub fn any_open(&self) -> bool {
        self.preferences_open
            || self.shortcuts_open
            || self.open_url_open
            || self.customize_toolbar_open
            || self.about_open
    }
}

pub fn open_preferences(state: &mut DialogsState, settings: &Settings) {
    state.preferences = Some(PreferencesDraft::from_settings(settings));
    state.preferences_error = None;
    state.preferences_open = true;
    state.preferences_window = state.preferences_window.wrapping_add(1);
}

pub fn open_shortcuts(state: &mut DialogsState) {
    state.shortcuts_open = true;
    state.recording = None;
    state.shortcuts_error = None;
    state.shortcuts_window = state.shortcuts_window.wrapping_add(1);
}

pub fn open_url(state: &mut DialogsState) {
    state.open_url_open = true;
    state.open_url_error = None;
    state.open_url_window = state.open_url_window.wrapping_add(1);
}

pub fn open_toolbar_customization(state: &mut DialogsState) {
    state.customize_toolbar_open = true;
    state.customize_window = state.customize_window.wrapping_add(1);
}

pub fn open_about(state: &mut DialogsState) {
    state.about_open = true;
    state.about_window = state.about_window.wrapping_add(1);
}

/// Draw the open dialogs and apply their buttons.
pub fn show(
    ctx: &egui::Context,
    state: &mut DialogsState,
    settings: &mut Settings,
) -> DialogOutcome {
    let mut outcome = DialogOutcome::default();
    show_preferences(ctx, state, settings, &mut outcome);
    show_shortcuts(ctx, state, settings);
    show_open_url(ctx, state, &mut outcome);
    show_toolbar_customization(ctx, state, settings);
    show_about(ctx, state);
    outcome
}

/// A dialog window that opens centered in the VidCraft window but stays
/// movable: `default_pos` only applies until the user drags it somewhere.
fn centered<'a>(window: egui::Window<'a>, ctx: &egui::Context) -> egui::Window<'a> {
    window
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center())
}

fn show_open_url(ctx: &egui::Context, state: &mut DialogsState, outcome: &mut DialogOutcome) {
    if !state.open_url_open {
        return;
    }
    let mut open = true;
    let mut submit = false;
    let window_id = egui::Id::new(("open-url-dialog", state.open_url_window));
    centered(egui::Window::new("Open URL").id(window_id), ctx)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.label("Media or YouTube URL:");
            ui.add(
                egui::TextEdit::singleline(&mut state.open_url_text)
                    .desired_width(360.0)
                    .hint_text("https://..."),
            );
            if let Some(error) = &state.open_url_error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.horizontal(|ui| {
                if ui.button("Open").clicked() {
                    submit = true;
                }
                if ui.button("Cancel").clicked() {
                    state.open_url_open = false;
                }
            });
        });
    if submit {
        let url = state.open_url_text.trim().to_string();
        if url.is_empty() {
            state.open_url_error = Some("Enter a URL.".to_string());
        } else {
            outcome.open_url = Some(url);
            state.open_url_open = false;
            state.open_url_text.clear();
            state.open_url_error = None;
        }
    }
    if !open {
        state.open_url_open = false;
    }
}

fn show_toolbar_customization(
    ctx: &egui::Context,
    state: &mut DialogsState,
    settings: &mut Settings,
) {
    if !state.customize_toolbar_open {
        return;
    }
    let mut open = true;
    let window_id = egui::Id::new(("customize-dialog", state.customize_window));
    centered(egui::Window::new("Customize Toolbar").id(window_id), ctx)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.label("Visible toolbars:");
            for name in actions::toolbar_names() {
                let mut visible = ui_state::toolbar_preference(settings, name);
                if ui.checkbox(&mut visible, name).changed() {
                    ui_state::set_toolbar_preference(settings, name, visible);
                    let _ = settings.save();
                }
            }
        });
    if !open {
        state.customize_toolbar_open = false;
    }
}

fn show_about(ctx: &egui::Context, state: &mut DialogsState) {
    if !state.about_open {
        return;
    }
    let mut open = true;
    let window_id = egui::Id::new(("about-dialog", state.about_window));
    centered(egui::Window::new("About VidCraft").id(window_id), ctx)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.heading("VidCraft");
            ui.label("A video player written in Rust with egui and libmpv.");
            ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
            ui.label("Ported from PideoPlayer (Qt).");
        });
    if !open {
        state.about_open = false;
    }
}

/// One `#RRGGBB` row: text field plus an sRGB colour picker.
fn hex_color_row(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str) {
    ui.label(label);
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(value)
                .desired_width(90.0)
                .hint_text(hint),
        );
        let mut rgb = crate::subtitle::parse_hex_rgb(value)
            .map(|(r, g, b)| [r, g, b])
            .unwrap_or([0, 0, 0]);
        if egui::color_picker::color_edit_button_srgb(ui, &mut rgb).changed() {
            *value = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
        }
    });
    ui.end_row();
}

fn show_preferences(
    ctx: &egui::Context,
    state: &mut DialogsState,
    settings: &mut Settings,
    outcome: &mut DialogOutcome,
) {
    if !state.preferences_open {
        return;
    }
    let mut open = true;
    let mut draft = state
        .preferences
        .take()
        .unwrap_or_else(|| PreferencesDraft::from_settings(settings));
    let (mut apply, mut cancel) = (false, false);
    let window_id = egui::Id::new(("preferences-dialog", state.preferences_window));
    centered(egui::Window::new("Preferences").id(window_id), ctx)
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(480.0)
        .show(ctx, |ui| {
            // The settings can be taller than the window on small screens:
            // scroll them, keeping OK/Cancel fixed below.
            let max_height = (ctx.content_rect().height() - 140.0).max(200.0);
            egui::ScrollArea::vertical()
                .max_height(max_height)
                .show(ui, |ui| {
            ui.heading("Playback");
            egui::Grid::new("preferences-playback")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Default speed:");
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.default_speed)
                            .desired_width(90.0)
                            .hint_text("e.g. 1.00"),
                    );
                    ui.end_row();
                    ui.label("Seek step:");
                    ui.add(egui::DragValue::new(&mut draft.seek_step).range(1..=600).suffix(" s"));
                    ui.end_row();
                });
            ui.checkbox(&mut draft.resume_enabled, "Remember playback position");
            if ui.button("Clear resume history").clicked() {
                draft.clear_resume = true;
            }
            if draft.clear_resume {
                ui.label("Resume history will be cleared when you press OK.");
            }
            ui.separator();
            ui.heading("Storyboard");
            ui.horizontal(|ui| {
                ui.label("Decode threads:");
                egui::ComboBox::from_id_salt("storyboard-threads")
                    .selected_text(draft.storyboard_threads.to_string())
                    .show_ui(ui, |ui| {
                        for threads in 1..=crate::storyboard::generator::MAX_DECODE_THREADS {
                            ui.selectable_value(
                                &mut draft.storyboard_threads,
                                threads as i32,
                                threads.to_string(),
                            );
                        }
                    });
                ui.label("(applies immediately)");
            });
            ui.separator();
            ui.heading("File Dialog");
            ui.checkbox(
                &mut draft.show_previews,
                "Show video previews in the open dialog",
            );
            ui.separator();
            ui.heading("Folder Scan");
            ui.checkbox(&mut draft.auto_scan, "Auto-add folder files on open");
            ui.checkbox(&mut draft.scan_recursive, "Recursive folder scan");
            ui.separator();
            ui.heading("Subtitle");
            egui::Grid::new("preferences-subtitle")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Preferred languages:");
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.subtitle.languages)
                            .desired_width(150.0)
                            .hint_text("vi,en"),
                    );
                    ui.end_row();
                    ui.label("Font:");
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.subtitle.font)
                            .desired_width(150.0)
                            .hint_text("system default"),
                    );
                    ui.end_row();
                    ui.label("Font size:");
                    ui.add(
                        egui::DragValue::new(&mut draft.subtitle.font_size_percent)
                            .range(2.0..=12.0)
                            .suffix(" %"),
                    );
                    ui.end_row();
                    hex_color_row(ui, "Text color:", &mut draft.subtitle.text_color, "#FFFFFF");
                    ui.label("Outline:");
                    ui.add(
                        egui::DragValue::new(&mut draft.subtitle.outline_px)
                            .range(0.0..=6.0)
                            .suffix(" px"),
                    );
                    ui.end_row();
                    hex_color_row(ui, "Outline color:", &mut draft.subtitle.outline_color, "#000000");
                    ui.label("Background opacity:");
                    ui.add(
                        egui::DragValue::new(&mut draft.subtitle.background_opacity)
                            .range(0..=100)
                            .suffix(" %"),
                    );
                    ui.end_row();
                    ui.label("Bottom margin:");
                    ui.add(
                        egui::DragValue::new(&mut draft.subtitle.bottom_margin_percent)
                            .range(0.0..=40.0)
                            .suffix(" %"),
                    );
                    ui.end_row();
                    ui.label("Encoding fallback:");
                    egui::ComboBox::from_id_salt("subtitle-encoding")
                        .selected_text(crate::subtitle::encoding_label(
                            &draft.subtitle.fallback_encoding,
                        ))
                        .show_ui(ui, |ui| {
                            for (id, label) in crate::subtitle::ENCODINGS
                                .iter()
                                .filter(|(id, _)| *id != "auto")
                            {
                                ui.selectable_value(
                                    &mut draft.subtitle.fallback_encoding,
                                    (*id).to_string(),
                                    *label,
                                );
                            }
                        });
                    ui.end_row();
                });
            ui.checkbox(&mut draft.subtitle.sdh, "Prefer SDH/CC tracks");
            ui.checkbox(
                &mut draft.subtitle.override_ass_style,
                "Override ASS/SSA style",
            );
            if let Some(error) = &state.preferences_error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
                });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("OK").clicked() {
                    apply = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
    if apply {
        match draft.default_speed.trim().parse::<f64>() {
            Ok(speed) if speed > 0.0 && speed <= 4.0 => {
                if crate::subtitle::parse_hex_rgb(&draft.subtitle.text_color).is_none() {
                    state.preferences_error =
                        Some("Subtitle text color must be #RRGGBB.".to_string());
                    state.preferences = Some(draft);
                } else if crate::subtitle::parse_hex_rgb(&draft.subtitle.outline_color).is_none() {
                    state.preferences_error =
                        Some("Subtitle outline color must be #RRGGBB.".to_string());
                    state.preferences = Some(draft);
                } else {
                    settings.set("playback/defaultSpeed", speed);
                    settings.set("playback/seekStep", draft.seek_step);
                    let previous_threads =
                        settings.get_int("storyboard/threads").unwrap_or(1);
                    settings.set("storyboard/threads", draft.storyboard_threads);
                    if i64::from(draft.storyboard_threads) != previous_threads {
                        outcome.storyboard_threads = Some(draft.storyboard_threads as usize);
                    }
                    settings.set(crate::resume::ENABLED_KEY, draft.resume_enabled);
                    if draft.clear_resume {
                        crate::resume::clear_all(settings);
                        outcome.resume_history_cleared = true;
                    }
                    settings.set("fileDialog/showPreviews", draft.show_previews);
                    settings.set("autoScanFolder", draft.auto_scan);
                    settings.set("scanRecursive", draft.scan_recursive);
                    draft.subtitle.save(settings);
                    let _ = settings.save();
                    state.preferences_open = false;
                    state.preferences_error = None;
                    outcome.preferences_applied = true;
                }
            }
            _ => {
                state.preferences_error =
                    Some("Default speed must be a number between 0.25 and 4.0.".to_string());
                state.preferences = Some(draft);
            }
        }
    } else if cancel || !open {
        state.preferences_open = false;
        state.preferences_error = None;
    } else {
        state.preferences = Some(draft);
    }
}

fn show_shortcuts(ctx: &egui::Context, state: &mut DialogsState, settings: &mut Settings) {
    if !state.shortcuts_open {
        return;
    }
    let mut open = true;
    let mut reset: Option<String> = None;
    let window_id = egui::Id::new(("shortcuts-dialog", state.shortcuts_window));
    centered(egui::Window::new("Keyboard Shortcuts").id(window_id), ctx)
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(480.0)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .max_height(380.0)
                .show(ui, |ui| {
                    egui::Grid::new("shortcuts-grid")
                        .num_columns(3)
                        .striped(true)
                        .spacing([10.0, 4.0])
                        .show(ui, |ui| {
                            for action in actions::ACTIONS {
                                let key = format!("shortcuts/{}", action.id);
                                let overridden = settings.get(&key).is_some();
                                let spec = settings
                                    .get(&key)
                                    .or(action.shortcut)
                                    .unwrap_or("");
                                ui.label(action.label);
                                ui.monospace(if spec.is_empty() { "–" } else { spec });
                                ui.horizontal(|ui| {
                                    if ui.small_button("Record").clicked() {
                                        state.recording = Some(action.id.to_string());
                                        state.shortcuts_error = None;
                                    }
                                    if overridden && ui.small_button("Reset").clicked() {
                                        reset = Some(key.clone());
                                    }
                                });
                                ui.end_row();
                            }
                        });
                });
            if let Some(id) = state.recording.clone() {
                ui.separator();
                ui.label(format!("Press a key combination for {id} (Esc cancels)"));
                if let Some(spec) = captured_key(ctx) {
                    if spec.is_empty() {
                        state.recording = None;
                    } else {
                        match set_shortcut(settings, &id, &spec) {
                            Ok(()) => {
                                state.recording = None;
                                state.shortcuts_error = None;
                            }
                            Err(message) => state.shortcuts_error = Some(message),
                        }
                    }
                }
            }
            if let Some(error) = &state.shortcuts_error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            let conflicts = shortcuts::conflicts(&shortcuts::bindings_with_overrides(settings));
            if !conflicts.is_empty() {
                ui.separator();
                ui.label("Conflicts:");
                for conflict in conflicts {
                    ui.colored_label(ui.visuals().warn_fg_color, conflict);
                }
            }
        });
    if let Some(key) = reset {
        settings.remove(&key);
        let _ = settings.save();
    }
    if !open {
        state.shortcuts_open = false;
        state.recording = None;
    }
}

/// Store a shortcut override after validating it and checking conflicts.
pub fn set_shortcut(settings: &mut Settings, action_id: &str, spec: &str) -> Result<(), String> {
    let key = format!("shortcuts/{action_id}");
    if spec.is_empty() {
        settings.remove(&key);
        let _ = settings.save();
        return Ok(());
    }
    let parsed = shortcuts::parse(spec)
        .ok_or_else(|| format!("Invalid shortcut: {spec}"))?;
    let mut bindings = shortcuts::bindings_with_overrides(settings);
    match bindings.iter_mut().find(|(id, _)| id == action_id) {
        Some(entry) => entry.1 = parsed,
        None => bindings.push((action_id.to_string(), parsed)),
    }
    let conflicts: Vec<String> = shortcuts::conflicts(&bindings)
        .into_iter()
        .filter(|conflict| conflict.contains(action_id))
        .collect();
    if !conflicts.is_empty() {
        return Err(format!("Shortcut conflicts: {}", conflicts.join("; ")));
    }
    settings.set(&key, spec);
    let _ = settings.save();
    Ok(())
}

/// The key combination pressed this frame, Qt-style (`Ctrl+O`), or an empty
/// string when Escape cancels recording.
fn captured_key(ctx: &egui::Context) -> Option<String> {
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
            let Some(name) = key_name(*key) else {
                continue;
            };
            let mut parts = Vec::new();
            if modifiers.ctrl {
                parts.push("Ctrl");
            }
            if modifiers.alt {
                parts.push("Alt");
            }
            if modifiers.shift {
                parts.push("Shift");
            }
            if modifiers.mac_cmd {
                parts.push("Meta");
            }
            parts.push(name);
            return Some(parts.join("+"));
        }
        None
    })
}

/// Qt-style name of an egui key.
fn key_name(key: egui::Key) -> Option<&'static str> {
    use egui::Key;
    Some(match key {
        Key::A => "A", Key::B => "B", Key::C => "C", Key::D => "D", Key::E => "E",
        Key::F => "F", Key::G => "G", Key::H => "H", Key::I => "I", Key::J => "J",
        Key::K => "K", Key::L => "L", Key::M => "M", Key::N => "N", Key::O => "O",
        Key::P => "P", Key::Q => "Q", Key::R => "R", Key::S => "S", Key::T => "T",
        Key::U => "U", Key::V => "V", Key::W => "W", Key::X => "X", Key::Y => "Y",
        Key::Z => "Z",
        Key::Num0 => "0", Key::Num1 => "1", Key::Num2 => "2", Key::Num3 => "3",
        Key::Num4 => "4", Key::Num5 => "5", Key::Num6 => "6", Key::Num7 => "7",
        Key::Num8 => "8", Key::Num9 => "9",
        Key::F1 => "F1", Key::F2 => "F2", Key::F3 => "F3", Key::F4 => "F4",
        Key::F5 => "F5", Key::F6 => "F6", Key::F7 => "F7", Key::F8 => "F8",
        Key::F9 => "F9", Key::F10 => "F10", Key::F11 => "F11", Key::F12 => "F12",
        Key::Space => "Space",
        Key::Enter => "Return",
        Key::Tab => "Tab",
        Key::Backspace => "Backspace",
        Key::Delete => "Delete",
        Key::Insert => "Insert",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        Key::ArrowLeft => "Left",
        Key::ArrowRight => "Right",
        Key::ArrowUp => "Up",
        Key::ArrowDown => "Down",
        Key::Minus => "-",
        Key::Plus => "+",
        Key::Equals => "=",
        Key::Comma => ",",
        Key::Period => ".",
        Key::Slash => "/",
        Key::Backslash => "\\\\",
        Key::Semicolon => ";",
        Key::Quote => "'",
        Key::OpenBracket => "[",
        Key::CloseBracket => "]",
        Key::Backtick => "`",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_names_are_qt_style() {
        assert_eq!(key_name(egui::Key::O), Some("O"));
        assert_eq!(key_name(egui::Key::Enter), Some("Return"));
        assert_eq!(key_name(egui::Key::ArrowLeft), Some("Left"));
        assert_eq!(key_name(egui::Key::F11), Some("F11"));
        assert_eq!(key_name(egui::Key::Space), Some("Space"));
    }

    #[test]
    fn shortcut_overrides_validate_and_check_conflicts() {
        let mut settings = Settings::with_defaults();
        assert!(set_shortcut(&mut settings, "playback.playPause", "P").is_ok());
        assert_eq!(settings.get("shortcuts/playback.playPause"), Some("P"));
        // Ctrl+O is already taken by File > Open File.
        assert!(set_shortcut(&mut settings, "playback.playPause", "Ctrl+O").is_err());
        // Invalid specs are rejected.
        assert!(set_shortcut(&mut settings, "playback.playPause", "Ctrl+").is_err());
        // An empty spec removes the override.
        assert!(set_shortcut(&mut settings, "playback.playPause", "").is_ok());
        assert!(settings.get("shortcuts/playback.playPause").is_none());
    }

    #[test]
    fn preferences_draft_reads_settings() {
        let mut settings = Settings::with_defaults();
        settings.set("playback/defaultSpeed", 1.5);
        settings.set("playback/seekStep", 5);
        settings.set("storyboard/threads", 4);
        settings.set("fileDialog/showPreviews", false);
        let draft = PreferencesDraft::from_settings(&settings);
        assert_eq!(draft.default_speed, "1.50");
        assert_eq!(draft.seek_step, 5);
        assert_eq!(draft.storyboard_threads, 4);
        assert!(!draft.show_previews);
        assert!(draft.auto_scan);
        assert!(!draft.scan_recursive);
    }

    #[test]
    fn reopening_a_dialog_renews_its_window_id() {
        // egui keeps a dragged position per window id: a reopen must use a
        // fresh id so the dialog starts centered again.
        let mut state = DialogsState::default();
        open_url(&mut state);
        let first = state.open_url_window;
        state.open_url_open = false;
        open_url(&mut state);
        assert_ne!(first, state.open_url_window);
        // Every dialog has its own generation (opening one never moves another).
        let shortcuts_before = state.shortcuts_window;
        open_shortcuts(&mut state);
        open_url(&mut state);
        assert_eq!(state.shortcuts_window, shortcuts_before + 1);
    }

    #[test]
    fn dialogs_open_centered_and_stay_movable() {
        let ctx = egui::Context::default();
        let mut rect = egui::Rect::NOTHING;
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ui| {
                if let Some(response) = centered(egui::Window::new("Preferences"), ui.ctx())
                    .movable(true)
                    .show(ui.ctx(), |ui| {
                        ui.label("content");
                    })
                {
                    rect = response.response.rect;
                }
            },
        );
        output.drop_without_applying_deltas();
        let center = ctx.content_rect().center();
        assert!(
            (rect.center() - center).length() < 1.0,
            "dialog at {:?}, expected centered on {center:?}",
            rect.center()
        );
    }
}
