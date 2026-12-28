//! Window chrome: title bar, toolbar, dialogs, context menu, file dialog,
//! theme resolution, fullscreen cursor auto-hide and window geometry.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::actions::CheckableState;
use crate::player::Player;
use crate::settings::Settings;
use crate::theme::{self, AppearanceMode, ThemeId, Tokens};
use crate::ui::context_menu::{self, ContextMenuState};
use crate::ui::dialogs::{self, DialogOutcome, DialogsState};
use crate::ui::file_preview::FilePreview;
use crate::ui::title_bar::{self, TitleBarState, TitleBarStyle};
use crate::ui_state::{self, UiState};
use crate::settings::keys;

/// What an open file dialog is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DialogPurpose {
    OpenMedia,
    OpenFolder,
    AddFiles,
    SavePlaylist,
    LoadPlaylist,
    OpenSubtitle,
    LoadEqPreset,
    SaveEqPreset,
}

/// A file picked by the dialog, dispatched by the app (it touches the
/// playlist and subtitle controllers).
#[derive(Debug)]
pub(crate) enum FileAction {
    OpenMedia(PathBuf),
    AddFiles(Vec<PathBuf>),
    OpenFolder(PathBuf),
    OpenSubtitle(PathBuf),
    LoadPlaylist(PathBuf),
    SavePlaylist(PathBuf),
    LoadEqPreset(PathBuf),
    SaveEqPreset(PathBuf),
}

/// Cursor auto-hide in fullscreen: the pointer disappears after 3 s without
/// movement and comes back on the next move.
#[derive(Debug, Default)]
pub(crate) struct CursorAutohide {
    last_pos: Option<egui::Pos2>,
    last_move: Option<Instant>,
    pub(super) hidden: bool,
}

impl CursorAutohide {
    pub(super) const IDLE: Duration = Duration::from_secs(3);

    /// Feed one frame. Returns `Some(visible)` when the cursor visibility must
    /// change, and how long until `update` must run again (so the hide fires
    /// without any input event).
    pub(super) fn update(
        &mut self,
        now: Instant,
        pointer: Option<egui::Pos2>,
        fullscreen: bool,
    ) -> (Option<bool>, Option<Duration>) {
        if !fullscreen {
            self.last_pos = pointer;
            self.last_move = None;
            if self.hidden {
                self.hidden = false;
                return (Some(true), None);
            }
            return (None, None);
        }
        if pointer != self.last_pos {
            self.last_pos = pointer;
            self.last_move = Some(now);
            let shown = if self.hidden {
                self.hidden = false;
                Some(true)
            } else {
                None
            };
            // Schedule the hide even if nothing else repaints.
            return (shown, Some(Self::IDLE));
        }
        let last_move = match self.last_move {
            Some(last) => last,
            None => {
                self.last_move = Some(now);
                now
            }
        };
        let elapsed = now.saturating_duration_since(last_move);
        if !self.hidden && elapsed >= Self::IDLE {
            self.hidden = true;
            return (Some(false), None);
        }
        if self.hidden {
            (None, None)
        } else {
            (None, Some(Self::IDLE.saturating_sub(elapsed)))
        }
    }
}

/// Owns the window frame state: chrome widgets, dialogs, theme and geometry.
pub(crate) struct WindowChrome {
    pub(crate) title_bar_state: TitleBarState,
    pub(crate) dialogs: DialogsState,
    pub(crate) context_menu: Option<ContextMenuState>,
    pub(crate) cursor_autohide: CursorAutohide,
    pub(crate) applied_fullscreen: bool,
    pub(crate) applied_panscan: bool,
    pub(crate) applied_mute: bool,
    pub(crate) applied_always_on_top: bool,
    pub(crate) applied_theme: Option<(ThemeId, bool)>,
    pub(crate) tokens: Tokens,
    pub(crate) file_dialog: egui_file_dialog::FileDialog,
    /// Bumped on every file-dialog opening: a fresh egui window id makes it
    /// reopen centered instead of at the last dragged position.
    pub(crate) file_dialog_generation: u64,
    /// Poster preview of the file selected in the file dialog.
    pub(crate) file_preview: FilePreview,
    pub(crate) dialog_purpose: Option<DialogPurpose>,
    pub(crate) last_window_rect: Option<egui::Rect>,
    pub(crate) window_maximized: bool,
}

impl WindowChrome {
    pub(crate) fn new(checkables: &CheckableState) -> Self {
        let file_dialog = egui_file_dialog::FileDialog::with_file_system(
            // Only labelled data/video mounts - never the system drive.
            crate::ui::file_devices::VidCraftFileSystem::shared(),
        )
        .title("VidCraft")
        .add_file_filter_extensions("Media", crate::library::media_types::EXTENSIONS.to_vec())
        .default_file_filter("Media")
        .add_file_filter_extensions("Playlist", vec!["m3u", "m3u8"])
        .add_file_filter_extensions("Subtitle", crate::subtitle::EXTENSIONS.to_vec())
        .add_file_filter_extensions("EQ preset", vec!["json"])
        .add_save_extension("Playlist", "m3u8")
        .add_save_extension("EQ preset", "json")
        .default_save_extension("Playlist");
        Self {
            title_bar_state: TitleBarState::default(),
            dialogs: DialogsState::default(),
            context_menu: None,
            cursor_autohide: CursorAutohide::default(),
            // The window starts unfullscreen unless run() restores it, so let
            // the first frame apply a persisted fullscreen preference.
            applied_fullscreen: false,
            applied_panscan: checkables.panscan,
            applied_mute: checkables.mute,
            applied_always_on_top: checkables.always_on_top,
            applied_theme: None,
            tokens: theme::tokens_for(ThemeId::ProMedium),
            file_dialog,
            file_dialog_generation: 0,
            file_preview: Default::default(),
            dialog_purpose: None,
            last_window_rect: None,
            window_maximized: false,
        }
    }

    /// Self-drawn title bar with the menus (skipped in fullscreen).
    pub(crate) fn title_bar(
        &mut self,
        ui: &mut egui::Ui,
        frame: &mut eframe::Frame,
        checkables: &mut CheckableState,
        ui_state: &UiState,
        settings: &mut Settings,
    ) {
        if checkables.fullscreen {
            return;
        }
        title_bar::title_bar(
            ui,
            frame,
            checkables,
            &mut self.title_bar_state,
            settings,
            TitleBarStyle {
                tokens: &self.tokens,
                show_menus: ui_state.effective_visible(ui_state::MENU_BAR_VISIBLE),
            },
        );
    }

    pub(crate) fn toolbar(
        &mut self,
        ui: &mut egui::Ui,
        checkables: &mut CheckableState,
        settings: &Settings,
        ui_state: &UiState,
        playing: bool,
    ) {
        if !ui_state.effective_visible(ui_state::TOOLBARS_VISIBLE) {
            return;
        }
        egui::Panel::top("toolbar").show(ui, |ui| {
            crate::ui::toolbar::toolbars_ui(checkables, ui, playing, settings);
        });
    }

    /// Resolve and apply the PhotoCraft-style appearance every time the saved
    /// mode/slots (or the OS appearance in Auto) change.
    pub(crate) fn resolve_theme(&mut self, ui: &mut egui::Ui, settings: &Settings) {
        let system_light = ui.ctx().system_theme().map(|t| t == egui::Theme::Light);
        let mode =
            AppearanceMode::parse(settings.str_setting(keys::INTERFACE_APPEARANCE_MODE))
                .unwrap_or(AppearanceMode::Dark);
        let light =
            ThemeId::parse_in(settings.str_setting(keys::INTERFACE_LIGHT_THEME), false)
                .unwrap_or(ThemeId::ProLight);
        let dark = ThemeId::parse_in(
            settings.str_setting(keys::INTERFACE_DARK_THEME),
            true,
        )
        .unwrap_or(ThemeId::ProMedium);
        let (theme_id, is_dark) = theme::resolve(mode, system_light, light, dark);
        if self.applied_theme != Some((theme_id, is_dark)) {
            self.tokens = theme::tokens_for(theme_id);
            theme::apply(ui.ctx(), self.tokens);
            self.applied_theme = Some((theme_id, is_dark));
        }
    }

    /// Fullscreen cursor auto-hide, fed once per frame.
    pub(crate) fn update_cursor(&mut self, ui: &mut egui::Ui, now: Instant, fullscreen: bool) {
        let pointer = ui.ctx().input(|input| input.pointer.hover_pos());
        let (change, repaint) = self.cursor_autohide.update(now, pointer, fullscreen);
        if let Some(visible) = change {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CursorVisible(visible));
        }
        if let Some(after) = repaint {
            ui.ctx().request_repaint_after(after);
        }
    }

    /// Remember the window geometry for the next launch (saved on exit).
    pub(crate) fn track_window(&mut self, ui: &egui::Ui) {
        self.window_maximized = ui.input(|input| input.viewport().maximized.unwrap_or(false));
        if let Some(rect) = ui.input(|input| input.viewport().outer_rect) {
            if !self.window_maximized {
                self.last_window_rect = Some(rect);
            }
        }
    }

    /// Right-click menus on the video surface and the control panel.
    pub(crate) fn context_menu(
        &mut self,
        ui: &egui::Ui,
        video_rect: egui::Rect,
        control_rect: egui::Rect,
        checkables: &mut CheckableState,
        settings: &mut Settings,
        ui_state: &mut UiState,
    ) {
        let just_opened =
            context_menu::detect(ui, video_rect, control_rect, &mut self.context_menu);
        if let Some(command) = context_menu::show(
            ui.ctx(),
            &mut self.context_menu,
            checkables,
            settings,
            ui_state,
            just_opened,
        ) {
            checkables.push_command(command);
        }
    }

    /// Draw the open dialogs; the app applies the outcome to its controllers.
    pub(crate) fn show_dialogs(
        &mut self,
        ctx: &egui::Context,
        settings: &mut Settings,
    ) -> DialogOutcome {
        dialogs::show(ctx, &mut self.dialogs, settings)
    }

    /// Leave fullscreen before showing a dialog: fullscreen may only show the
    /// video, the control panel and the right-click menu. Stored preferences
    /// are untouched and apply again when fullscreen is re-entered.
    pub(crate) fn leave_fullscreen_for_dialog(
        &mut self,
        ctx: &egui::Context,
        checkables: &mut CheckableState,
    ) {
        if checkables.fullscreen {
            checkables.fullscreen = false;
            self.applied_fullscreen = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
    }

    pub(crate) fn open_dialog(
        &mut self,
        purpose: DialogPurpose,
        ctx: &egui::Context,
        checkables: &mut CheckableState,
    ) {
        self.leave_fullscreen_for_dialog(ctx, checkables);
        self.dialog_purpose = Some(purpose);
        // Fresh window id per opening: it always reopens centered, never at
        // the position it was dragged to last time.
        self.file_dialog_generation = self.file_dialog_generation.wrapping_add(1);
        self.file_dialog.config_mut().id = Some(egui::Id::new((
            "file-dialog",
            self.file_dialog_generation,
        )));
        match purpose {
            DialogPurpose::OpenMedia
            | DialogPurpose::LoadPlaylist
            | DialogPurpose::OpenSubtitle
            | DialogPurpose::LoadEqPreset => self.file_dialog.pick_file(),
            DialogPurpose::OpenFolder => self.file_dialog.pick_directory(),
            DialogPurpose::AddFiles => self.file_dialog.pick_multiple(),
            DialogPurpose::SavePlaylist | DialogPurpose::SaveEqPreset => self.file_dialog.save_file(),
        }
    }

    /// Run the file dialog; returns the picked file for the app to dispatch.
    pub(crate) fn pump_file_dialog(
        &mut self,
        ctx: &egui::Context,
        settings: &Settings,
    ) -> Option<FileAction> {
        self.dialog_purpose?;
        // Each opening has a fresh window id, so this default centers it; the
        // user can still drag it while it is open.
        let config = self.file_dialog.config_mut();
        let size = config.default_size;
        config.default_pos = Some(ctx.content_rect().center() - size / 2.0);
        // Optional poster preview of the selected file (Dolphin's cached
        // video thumbnails, decoded locally). The dialog always draws its
        // right panel when a custom closure is passed, so disabling the
        // preview means not passing one at all.
        if settings.bool_setting(keys::FILE_DIALOG_SHOW_PREVIEWS) {
            self.file_dialog.set_right_panel_width(260.0);
            let preview = &mut self.file_preview;
            let mut right_panel = |ui: &mut egui::Ui, dialog: &mut egui_file_dialog::FileDialog| {
                preview.show(ui, dialog.selected_entry());
            };
            self.file_dialog
                .update_with_right_panel_ui(ctx, &mut right_panel);
        } else {
            self.file_dialog.clear_right_panel_width();
            self.file_dialog.update(ctx);
        }
        // Escape / the window's close button leaves the dialog Closed with
        // nothing picked. Keep the purpose then and every shortcut stays
        // blocked for the rest of the session.
        if file_dialog_finished(self.file_dialog.state()) {
            self.dialog_purpose = None;
            return None;
        }
        let single = self.file_dialog.take_picked();
        let multiple = self.file_dialog.take_picked_multiple();
        let purpose = self.dialog_purpose?;
        match purpose {
            DialogPurpose::OpenMedia => single.map(|path| {
                self.dialog_purpose = None;
                FileAction::OpenMedia(path)
            }),
            DialogPurpose::AddFiles => multiple.map(|paths| {
                self.dialog_purpose = None;
                FileAction::AddFiles(paths)
            }),
            DialogPurpose::OpenFolder => single.map(|path| {
                self.dialog_purpose = None;
                FileAction::OpenFolder(path)
            }),
            DialogPurpose::OpenSubtitle => single.map(|path| {
                self.dialog_purpose = None;
                FileAction::OpenSubtitle(path)
            }),
            DialogPurpose::LoadPlaylist => single.map(|path| {
                self.dialog_purpose = None;
                FileAction::LoadPlaylist(path)
            }),
            DialogPurpose::SavePlaylist => single.map(|mut path| {
                self.dialog_purpose = None;
                if path.extension().is_none() {
                    path.set_extension("m3u8");
                }
                FileAction::SavePlaylist(path)
            }),
            DialogPurpose::LoadEqPreset => single.map(|path| {
                self.dialog_purpose = None;
                FileAction::LoadEqPreset(path)
            }),
            DialogPurpose::SaveEqPreset => single.map(|mut path| {
                self.dialog_purpose = None;
                if path.extension().is_none() {
                    path.set_extension("json");
                }
                FileAction::SaveEqPreset(path)
            }),
        }
    }

    /// Keep the window-level toggles in sync with the player and the OS.
    pub(crate) fn sync_effects(
        &mut self,
        ctx: &egui::Context,
        checkables: &mut CheckableState,
        player: &mut Player,
        settings: &mut Settings,
    ) {
        if checkables.fullscreen != self.applied_fullscreen {
            self.applied_fullscreen = checkables.fullscreen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(checkables.fullscreen));
        }
        if checkables.mute != self.applied_mute {
            self.applied_mute = checkables.mute;
            let _ = player.set_mute(checkables.mute);
            settings.set("mute", checkables.mute);
            let _ = settings.save();
        }
        if checkables.panscan != self.applied_panscan {
            self.applied_panscan = checkables.panscan;
            let _ = player.set_panscan(checkables.panscan);
        }
        if checkables.always_on_top != self.applied_always_on_top {
            self.applied_always_on_top = checkables.always_on_top;
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                if checkables.always_on_top {
                    egui::WindowLevel::AlwaysOnTop
                } else {
                    egui::WindowLevel::Normal
                },
            ));
        }
    }

    /// Write the window geometry once, at shutdown.
    pub(crate) fn save_geometry(&self, settings: &mut Settings, fullscreen: bool) {
        if self.window_maximized || fullscreen {
            return;
        }
        if let Some(rect) = self.last_window_rect {
            settings.set(
                keys::WINDOW_NORMAL_GEOMETRY,
                format!(
                    "{:.0},{:.0},{:.0},{:.0}",
                    rect.min.x,
                    rect.min.y,
                    rect.width(),
                    rect.height()
                ),
            );
        }
    }
}

/// The file dialog is done (cancelled or fully consumed): the purpose must
/// not survive it.
pub(super) fn file_dialog_finished(state: &egui_file_dialog::DialogState) -> bool {
    matches!(
        state,
        egui_file_dialog::DialogState::Closed | egui_file_dialog::DialogState::Cancelled
    )
}

/// Parse a stored `x,y,w,h` window geometry.
pub(super) fn parse_geometry(text: &str) -> Option<(egui::Pos2, egui::Vec2)> {
    let values: Vec<f32> = text
        .split(',')
        .map(|part| part.trim().parse::<f32>().ok())
        .collect::<Option<Vec<f32>>>()?;
    match values.as_slice() {
        [x, y, w, h] if *w > 0.0 && *h > 0.0 => Some((egui::pos2(*x, *y), egui::vec2(*w, *h))),
        _ => None,
    }
}

#[cfg(test)]
#[path = "../tests/app/chrome.rs"]
mod tests;
