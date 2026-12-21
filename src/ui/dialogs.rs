//! egui dialogs: Preferences (port of `PreferencesDialog`) and the Keyboard
//! Shortcuts customization with conflict checking (port of `ShortcutMap`).

use egui;

use crate::actions;
use crate::settings::Settings;
use crate::keymap;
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
    /// Storyboard enabled changed: Some(new value).
    pub storyboard_enabled: Option<bool>,
}

/// Preferences draft, edited until OK.
#[derive(Debug, Clone)]
struct PreferencesDraft {
    default_speed: String,
    seek_step: i32,
    multi_instance: bool,
    storyboard_enabled: bool,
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
            multi_instance: settings.get_bool("multiInstance").unwrap_or(true),
            storyboard_enabled: settings.get_bool("storyboard/enabled").unwrap_or(true),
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

/// Tabs of the Preferences dialog.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum PreferencesTab {
    #[default]
    Application,
    Playback,
    Storyboard,
    FileFolder,
    Subtitle,
    Others,
}

/// Dialog state kept by the app.
#[derive(Debug, Default)]
pub struct DialogsState {
    pub preferences_open: bool,
    preferences_tab: PreferencesTab,
    preferences: Option<PreferencesDraft>,
    preferences_error: Option<String>,
    pub shortcuts_open: bool,
    /// Action id whose shortcut is being recorded.
    recording: Option<String>,
    shortcuts_error: Option<String>,
    open_url_open: bool,
    open_url_text: String,
    open_url_error: Option<String>,
    /// Search text of the Keyboard Shortcuts editor.
    shortcut_filter: String,
    /// Category tab shown in the Keyboard Shortcuts editor.
    shortcut_tab: String,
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
    if state.shortcut_tab.is_empty() {
        state.shortcut_tab = shortcut_categories()
            .first()
            .copied()
            .unwrap_or_default()
            .to_string();
    }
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
            ui.horizontal_wrapped(|ui| {
                for (tab, label) in [
                    (PreferencesTab::Application, "Application"),
                    (PreferencesTab::Playback, "Playback"),
                    (PreferencesTab::Storyboard, "Storyboard"),
                    (PreferencesTab::FileFolder, "File & Folder"),
                    (PreferencesTab::Subtitle, "Subtitle"),
                    (PreferencesTab::Others, "Others"),
                ] {
                    ui.selectable_value(&mut state.preferences_tab, tab, label);
                }
            });
            ui.separator();
            let max_height = (ctx.content_rect().height() - 170.0).max(200.0);
            egui::ScrollArea::vertical()
                .max_height(max_height)
                .show(ui, |ui| {
            match state.preferences_tab {
            PreferencesTab::Application => {
            ui.checkbox(
                &mut draft.multi_instance,
                "Allow multiple windows (multi instance)",
            );
            if !draft.multi_instance {
                ui.label(
                    "One window: opening another video adds it to the playlist and plays it here.",
                );
            }
            ui.label("Applies on the next launch.");
            }
            PreferencesTab::Playback => {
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
            }
            PreferencesTab::Storyboard => {
            ui.checkbox(&mut draft.storyboard_enabled, "Show storyboard thumbnails");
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
            ui.label("Disabling stops storyboard decoding and frees storyboard RAM/VRAM.");
            }
            PreferencesTab::FileFolder => {
            ui.checkbox(
                &mut draft.show_previews,
                "Show video previews in the open dialog",
            );
            ui.separator();
            ui.heading("Folder Scan");
            ui.checkbox(&mut draft.auto_scan, "Auto-add folder files on open");
            ui.checkbox(&mut draft.scan_recursive, "Recursive folder scan");
            }
            PreferencesTab::Subtitle => {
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
            }
            PreferencesTab::Others => {
                ui.label(
                    egui::RichText::new("No other settings yet.")
                        .color(ui.visuals().weak_text_color()),
                );
            }
            }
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
                    settings.set("multiInstance", draft.multi_instance);
                    settings.set("playback/defaultSpeed", speed);
                    settings.set("playback/seekStep", draft.seek_step);
                    let previous_threads =
                        settings.get_int("storyboard/threads").unwrap_or(1);
                    let previous_storyboard_enabled =
                        settings.get_bool("storyboard/enabled").unwrap_or(true);
                    settings.set("storyboard/enabled", draft.storyboard_enabled);
                    settings.set("storyboard/threads", draft.storyboard_threads);
                    if i64::from(draft.storyboard_threads) != previous_threads {
                        outcome.storyboard_threads = Some(draft.storyboard_threads as usize);
                    }
                    if draft.storyboard_enabled != previous_storyboard_enabled {
                        outcome.storyboard_enabled = Some(draft.storyboard_enabled);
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

/// Top-level menu of each action, in table order: the editor's categories.
/// Static table -> computed once, never rebuilt per frame.
fn shortcut_categories() -> &'static [&'static str] {
    static CATEGORIES: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
    CATEGORIES.get_or_init(|| {
        let mut categories: Vec<&'static str> = Vec::new();
        for action in actions::ACTIONS {
            let category = action.menu_path.split('/').next().unwrap_or(action.menu_path);
            if !categories.contains(&category) {
                categories.push(category);
            }
        }
        categories
    })
}

/// Whether an action row matches the search text (label, id or key).
fn action_matches(action: &actions::Action, spec: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let needle = needle.to_lowercase();
    action.label.to_lowercase().contains(&needle)
        || action.id.to_lowercase().contains(&needle)
        || spec.to_lowercase().contains(&needle)
}

/// Remove every shortcut override and toggle flag; returns how many were
/// removed.
fn reset_all_shortcuts(settings: &mut Settings) -> usize {
    let keys = settings.keys_with_prefix("shortcuts/");
    for key in &keys {
        settings.remove(key);
    }
    if !keys.is_empty() {
        let _ = settings.save();
    }
    keys.len()
}

fn show_shortcuts(ctx: &egui::Context, state: &mut DialogsState, settings: &mut Settings) {
    if !state.shortcuts_open {
        return;
    }
    let mut open = true;
    let mut reset: Option<String> = None;
    let mut reset_all = false;
    let window_id = egui::Id::new(("shortcuts-dialog", state.shortcuts_window));
    centered(egui::Window::new("Keyboard Shortcuts").id(window_id), ctx)
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(560.0)
        .show(ctx, |ui| {
            // Recording banner: the keys are captured here and never reach
            // the widgets (they would click the focused button too).
            if let Some(id) = state.recording.clone() {
                let label = actions::metadata(&id).map_or(id.as_str(), |action| action.label);
                egui::Frame::group(ui.style())
                    .fill(ui.visuals().selection.bg_fill.gamma_multiply(0.25))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.strong(format!("Press a key combination for {label}"));
                            if ui.small_button("Cancel").clicked() {
                                state.recording = None;
                            }
                        });
                        ui.small("Escape cancels. Modifiers plus one key, e.g. Ctrl+Shift+O.");
                    });
                if let Some(spec) = keymap::capture(ctx) {
                    ctx.input_mut(|input| {
                        input
                            .events
                            .retain(|event| !matches!(event, egui::Event::Key { .. }));
                    });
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
                ui.separator();
            }

            ui.horizontal(|ui| {
                ui.label("Search:");
                ui.add(
                    egui::TextEdit::singleline(&mut state.shortcut_filter)
                        .desired_width(220.0)
                        .hint_text("action or key"),
                );
                if ui.button("Reset all").clicked() {
                    reset_all = true;
                }
            });
            if let Some(error) = &state.shortcuts_error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }

            let categories = shortcut_categories();
            ui.horizontal_wrapped(|ui| {
                for category in categories {
                    ui.selectable_value(
                        &mut state.shortcut_tab,
                        (*category).to_string(),
                        *category,
                    );
                }
            });
            ui.separator();
            let max_height = (ctx.content_rect().height() - 290.0).max(200.0);
            egui::ScrollArea::vertical()
                .max_height(max_height)
                // Fill the window width: otherwise the scrollbar sits at the
                // content's right edge, in the middle of the dialog.
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let category = state.shortcut_tab.as_str();
                    let rows: Vec<&actions::Action> = actions::ACTIONS
                        .iter()
                        .filter(|action| action.menu_path.split('/').next() == Some(category))
                        .filter(|action| {
                            action_matches(
                                action,
                                keymap::effective_spec(settings, action),
                                &state.shortcut_filter,
                            )
                        })
                        .collect();
                            // Three equal, roomy columns across the
                            // dialog (the grid otherwise shrinks each
                            // column to its content).
                            let spacing = 24.0;
                            let column =
                                ((ui.available_width() - 2.0 * spacing) / 3.0).max(80.0);
                            egui::Grid::new(("shortcuts-grid", category))
                                .num_columns(3)
                                .striped(true)
                                .spacing([spacing, 4.0])
                                .min_col_width(column)
                                .max_col_width(column)
                                .show(ui, |ui| {
                                    for action in rows {
                                        let key = format!("shortcuts/{}", action.id);
                                        let overridden = settings.get(&key).is_some();
                                        // Owned: the toggle checkbox below
                                        // mutates the settings.
                                        let spec = keymap::effective_spec(settings, action)
                                            .to_string();
                                        ui.add(
                                            egui::Label::new(action.label).truncate(),
                                        );
                                        ui.vertical(|ui| {
                                            ui.monospace(if spec.is_empty() {
                                                "–".to_string()
                                            } else {
                                                spec.clone()
                                            });
                                            if overridden {
                                                ui.small(format!(
                                                    "default: {}",
                                                    action.shortcut.unwrap_or("none")
                                                ));
                                            }
                                            // Checkable actions can have a
                                            // toggle shortcut: it flips the
                                            // state instead of setting it.
                                            if action.checkable {
                                                let mut toggle = keymap::toggle_enabled(
                                                    settings, action.id,
                                                );
                                                if ui
                                                    .checkbox(&mut toggle, "toggle")
                                                    .on_hover_text(
                                                        "The shortcut flips the state \
                                                         instead of turning it on",
                                                    )
                                                    .changed()
                                                {
                                                    keymap::set_toggle(
                                                        settings, action.id, toggle,
                                                    );
                                                }
                                            }
                                        });
                                        // Buttons hug the right edge of
                                        // the last column.
                                        ui.with_layout(
                                            egui::Layout::right_to_left(
                                                egui::Align::Center,
                                            ),
                                            |ui| {
                                                if overridden
                                                    && ui.small_button("Reset").clicked()
                                                {
                                                    reset = Some(key.clone());
                                                }
                                                if ui.small_button("Record").clicked() {
                                                    state.recording =
                                                        Some(action.id.to_string());
                                                    state.shortcuts_error = None;
                                                }
                                            },
                                        );
                                        ui.end_row();
                                    }
                                });
                });

            let conflicts = keymap::conflicts(&keymap::bindings(settings));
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
    if reset_all {
        reset_all_shortcuts(settings);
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
    let parsed = keymap::parse(spec)
        .ok_or_else(|| format!("Invalid shortcut: {spec}"))?;
    let mut bindings = keymap::bindings(settings);
    match bindings.iter_mut().find(|(id, _)| id == action_id) {
        Some(entry) => entry.1 = parsed,
        None => bindings.push((action_id.to_string(), parsed)),
    }
    let conflicts: Vec<String> = keymap::conflicts(&bindings)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_categories_and_search_follow_the_action_table() {
        let categories = shortcut_categories();
        assert_eq!(categories.first().copied(), Some("File"));
        for expected in ["Play", "Video", "Subtitle", "Playlist", "Tools", "Help"] {
            assert!(categories.contains(&expected), "missing {expected}");
        }
        // Unique and in table order.
        let mut unique = categories.to_vec();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), categories.len());

        let action = actions::metadata("playback.playPause").unwrap();
        assert!(action_matches(action, "Space", ""));
        assert!(action_matches(action, "Space", "play"));
        assert!(action_matches(action, "Space", "space"));
        assert!(!action_matches(action, "Space", "volume"));
    }

    #[test]
    fn reset_all_removes_only_shortcut_overrides() {
        let mut settings = Settings::with_defaults();
        let before = settings.keys_with_prefix("shortcuts/").len();
        settings.set("shortcuts/playback.playPause", "P");
        settings.set("shortcuts/file.savePlaylist", "Ctrl+S");
        settings.set("playback/seekStep", 5);
        assert_eq!(reset_all_shortcuts(&mut settings), before + 2);
        assert!(settings.get("shortcuts/playback.playPause").is_none());
        assert_eq!(settings.get("playback/seekStep"), Some("5"));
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
        settings.set("multiInstance", false);
        settings.set("fileDialog/showPreviews", false);
        let draft = PreferencesDraft::from_settings(&settings);
        assert_eq!(draft.default_speed, "1.50");
        assert_eq!(draft.seek_step, 5);
        assert_eq!(draft.storyboard_threads, 4);
        assert!(!draft.multi_instance);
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
