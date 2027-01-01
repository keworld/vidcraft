//! egui dialogs: Preferences (port of `PreferencesDialog`), the Keyboard
//! Shortcuts customization with conflict checking (port of `ShortcutMap`),
//! and auto-update status/consent dialogs.

use crate::settings::Settings;

mod about;
mod open_url;
mod preferences;
mod shortcuts;
mod toolbar;
pub mod update;

use about::show_about;
use open_url::show_open_url;
use preferences::{show_preferences, PreferencesDraft};
use shortcuts::{shortcut_categories, show_shortcuts};
use toolbar::show_toolbar_customization;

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

/// Dialog state kept by the app.
#[derive(Debug, Default)]
pub struct DialogsState {
    pub preferences_open: bool,
    preferences_tab: preferences::PreferencesTab,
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
pub(super) fn centered<'a>(window: egui::Window<'a>, ctx: &egui::Context) -> egui::Window<'a> {
    window
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center())
}

#[cfg(test)]
#[path = "../../tests/ui/dialogs/mod.rs"]
mod tests;
