//! Preferences dialog: draft, tabs, per-tab editors and the apply logic.

use crate::settings::Settings;
use crate::subtitle::SubtitlePrefs;

use super::{centered, DialogOutcome, DialogsState};
use crate::settings::keys;

/// Preferences draft, edited until OK.
#[derive(Debug, Clone)]
pub(super) struct PreferencesDraft {
    default_speed: String,
    seek_step: i32,
    multi_instance: bool,
    storyboard_enabled: bool,
    storyboard_threads: i32,
    show_previews: bool,
    filmstrip: bool,
    resume_enabled: bool,
    clear_resume: bool,
    auto_scan: bool,
    scan_recursive: bool,
    subtitle: SubtitlePrefs,
    visualizer_enabled: bool,
    visualizer_style: String,
    visualizer_theme: String,
    visualizer_bands: i32,
    visualizer_smoothing: f32,
    visualizer_fps: i32,
    visualizer_peak_hold: bool,
    visualizer_effects: bool,
    playlist_smooth_scroll: bool,
    auto_check_update: bool,
}

impl PreferencesDraft {
    pub(super) fn from_settings(settings: &Settings) -> Self {
        Self {
            default_speed: format!("{:.2}", settings.f64_setting(keys::PLAYBACK_DEFAULT_SPEED)),
            seek_step: settings.int_setting(keys::PLAYBACK_SEEK_STEP) as i32,
            multi_instance: settings.bool_setting("multiInstance"),
            storyboard_enabled: settings.bool_setting(keys::STORYBOARD_ENABLED),
            storyboard_threads: settings
                .int_setting(keys::STORYBOARD_THREADS)
                .clamp(1, crate::storyboard::generator::MAX_DECODE_THREADS as i64)
                as i32,
            show_previews: settings.bool_setting(keys::FILE_DIALOG_SHOW_PREVIEWS),
            filmstrip: settings.bool_setting(keys::PLAYLIST_FILMSTRIP),
            resume_enabled: settings
                .get_bool(crate::resume::ENABLED_KEY)
                .unwrap_or(true),
            clear_resume: false,
            auto_scan: settings.bool_setting("autoScanFolder"),
            scan_recursive: settings.bool_setting("scanRecursive"),
            subtitle: SubtitlePrefs::load(settings),
            visualizer_enabled: settings.bool_setting(keys::VISUALIZER_ENABLED),
            visualizer_style: settings.str_setting(keys::VISUALIZER_STYLE).to_string(),
            visualizer_theme: settings.str_setting(keys::VISUALIZER_THEME).to_string(),
            visualizer_bands: settings.int_setting(keys::VISUALIZER_BANDS) as i32,
            visualizer_smoothing: settings.f64_setting(keys::VISUALIZER_SMOOTHING) as f32,
            visualizer_fps: settings.int_setting(keys::VISUALIZER_FPS) as i32,
            visualizer_peak_hold: settings.bool_setting(keys::VISUALIZER_PEAK_HOLD),
            visualizer_effects: settings.bool_setting(keys::VISUALIZER_EFFECTS),
            playlist_smooth_scroll: settings.bool_setting(keys::PLAYLIST_SMOOTH_SCROLL),
            auto_check_update: settings.update_auto_check(),
        }
    }
}

/// Tabs of the Preferences dialog.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum PreferencesTab {
    #[default]
    Application,
    Playback,
    Storyboard,
    Visualizer,
    Playlist,
    FileFolder,
    Subtitle,
    Others,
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

pub(super) fn show_preferences(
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
                    (PreferencesTab::Visualizer, "Visualizer"),
                    (PreferencesTab::Playlist, "Playlist"),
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
            ui.checkbox(
                &mut draft.auto_check_update,
                "Auto check for update",
            );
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
            PreferencesTab::Visualizer => {
            ui.checkbox(
                &mut draft.visualizer_enabled,
                "Show the audio visualizer for audio-only files",
            );
            ui.label(
                "A file with a real video track always plays as video; album art counts as audio-only.",
            );
            egui::Grid::new("preferences-visualizer")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Style:");
                    egui::ComboBox::from_id_salt("visualizer-style")
                        .selected_text(
                            crate::visualizer::config::Style::find(&draft.visualizer_style)
                                .label(),
                        )
                        .show_ui(ui, |ui| {
                            for style in crate::visualizer::config::Style::ALL {
                                ui.selectable_value(
                                    &mut draft.visualizer_style,
                                    style.id().to_string(),
                                    style.label(),
                                );
                            }
                        });
                    ui.end_row();
                    ui.label("Theme:");
                    egui::ComboBox::from_id_salt("visualizer-theme")
                        .selected_text(
                            crate::visualizer::config::Theme::find(&draft.visualizer_theme).label,
                        )
                        .show_ui(ui, |ui| {
                            for theme in crate::visualizer::config::THEMES {
                                ui.selectable_value(
                                    &mut draft.visualizer_theme,
                                    theme.id.to_string(),
                                    theme.label,
                                );
                            }
                        });
                    ui.end_row();
                    ui.label("Bands:");
                    ui.add(
                        egui::DragValue::new(&mut draft.visualizer_bands).range(
                            crate::visualizer::config::MIN_BANDS as i32
                                ..=crate::visualizer::config::MAX_BANDS as i32,
                        ),
                    );
                    ui.end_row();
                    ui.label("Smoothing:");
                    ui.add(
                        egui::DragValue::new(&mut draft.visualizer_smoothing)
                            .range(
                                crate::visualizer::config::MIN_SMOOTHING
                                    ..=crate::visualizer::config::MAX_SMOOTHING,
                            )
                            .speed(0.05),
                    );
                    ui.end_row();
                    ui.label("FPS limit:");
                    egui::ComboBox::from_id_salt("visualizer-fps")
                        .selected_text(if draft.visualizer_fps == 0 {
                            "Unlimited".to_string()
                        } else {
                            draft.visualizer_fps.to_string()
                        })
                        .show_ui(ui, |ui| {
                            for fps in [0, 15, 24, 30, 60, 90, 120] {
                                let label = if fps == 0 {
                                    "Unlimited".to_string()
                                } else {
                                    fps.to_string()
                                };
                                ui.selectable_value(&mut draft.visualizer_fps, fps, label);
                            }
                        });
                    ui.end_row();
                });
            ui.checkbox(&mut draft.visualizer_peak_hold, "Peak hold markers");
            ui.checkbox(
                &mut draft.visualizer_effects,
                "Animated effects (flowing colors, glow, particles, ripples)",
            );
            }
            PreferencesTab::Playlist => {
            ui.checkbox(
                &mut draft.playlist_smooth_scroll,
                "Smooth scrolling (animate the mouse wheel)",
            );
            ui.label("Applies to the playlist grid immediately.");
            }
            PreferencesTab::FileFolder => {
            ui.checkbox(
                &mut draft.show_previews,
                "Show video previews in the open dialog",
            );
            ui.checkbox(
                &mut draft.filmstrip,
                "Draw film perforations on playlist thumbnails",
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
                    settings.set(keys::PLAYBACK_DEFAULT_SPEED, speed);
                    settings.set(keys::PLAYBACK_SEEK_STEP, draft.seek_step);
                    let previous_threads = settings.int_setting(keys::STORYBOARD_THREADS);
                    let previous_storyboard_enabled =
                        settings.bool_setting(keys::STORYBOARD_ENABLED);
                    settings.set(keys::STORYBOARD_ENABLED, draft.storyboard_enabled);
                    settings.set(keys::STORYBOARD_THREADS, draft.storyboard_threads);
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
                    settings.set(keys::FILE_DIALOG_SHOW_PREVIEWS, draft.show_previews);
                    settings.set(keys::PLAYLIST_FILMSTRIP, draft.filmstrip);
                    settings.set(keys::PLAYLIST_SMOOTH_SCROLL, draft.playlist_smooth_scroll);
                    settings.set(keys::VISUALIZER_ENABLED, draft.visualizer_enabled);
                    settings.set(keys::VISUALIZER_STYLE, draft.visualizer_style.clone());
                    settings.set(keys::VISUALIZER_THEME, draft.visualizer_theme.clone());
                    settings.set(keys::VISUALIZER_BANDS, draft.visualizer_bands);
                    settings.set(
                        keys::VISUALIZER_SMOOTHING,
                        f64::from(draft.visualizer_smoothing),
                    );
                    settings.set(keys::VISUALIZER_FPS, draft.visualizer_fps);
                    settings.set(keys::VISUALIZER_PEAK_HOLD, draft.visualizer_peak_hold);
                    settings.set(keys::VISUALIZER_EFFECTS, draft.visualizer_effects);
                    settings.set("autoScanFolder", draft.auto_scan);
                    settings.set("scanRecursive", draft.scan_recursive);
                    settings.set(keys::UPDATE_AUTO_CHECK, draft.auto_check_update);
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

#[cfg(test)]
#[path = "../../tests/ui/dialogs/preferences.rs"]
mod tests;
