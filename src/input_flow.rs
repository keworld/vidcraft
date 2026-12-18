//! Single entry point for per-frame input normalization and UI event policy.
//!
//! egui is the event framework of the app - this module does not re-route raw
//! events. What it owns is every cross-cutting decision about what the frame's
//! pointer/keyboard state *means* for VidCraft, so features never patch input
//! state on their own:
//!
//! - native window moves (the window manager swallows the pointer release);
//! - focus-follows-pointer over the control panel;
//! - which global shortcut is consumed this frame (most specific first).
//!
//! Everything here is a plain struct or pure function, unit-testable headless.

use std::cmp::Reverse;

use crate::settings::Settings;
use crate::shortcuts::{self, KeySpec};

/// Facts of one frame after normalization.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InputFacts {
    /// A pointer button is held (a stuck press from a window move is gone).
    pub pointer_down: bool,
    /// The pointer is inside the control panel.
    pub pointer_in_panel: bool,
    /// Tab was pressed: keyboard navigation owns the focus.
    pub keyboard_navigation: bool,
}

/// Cross-frame input state: the single owner of window-move detection and of
/// the panel focus policy.
#[derive(Debug, Default)]
pub struct InputFlow {
    window_move: WindowMoveTracker,
    panel_focus: PanelFocus,
}

impl InputFlow {
    /// Normalize the frame once, at the very start of `ui()`.
    ///
    /// `panel` is the control panel rect of the previous frame
    /// (`ControlPanelState::last_panel_rect`), `interaction_owned_elsewhere`
    /// is true while a dialog or menu owns the pointer.
    pub fn begin_frame(
        &mut self,
        ctx: &egui::Context,
        panel: Option<egui::Rect>,
        interaction_owned_elsewhere: bool,
    ) -> InputFacts {
        let outer = ctx.input(|input| input.viewport().outer_rect);
        let pointer_down = ctx.input(|input| input.pointer.any_down());
        if self.window_move.update(outer, pointer_down) {
            // The window manager consumed the release: restart from a clean
            // pointer state instead of staying "pressed" forever.
            ctx.input_mut(|input| input.pointer = egui::PointerState::default());
            self.panel_focus.reset();
        }
        // Read after the reset: the stuck press of the move is already gone.
        let pointer = ctx.input(|input| input.pointer.hover_pos());
        let pointer_in_panel = !interaction_owned_elsewhere
            && pointer.is_some_and(|pos| panel.is_some_and(|rect| rect.contains(pos)));
        let keyboard_navigation = ctx.input(tab_pressed);
        InputFacts {
            pointer_down: ctx.input(|input| input.pointer.any_down()),
            pointer_in_panel,
            keyboard_navigation,
        }
    }

    /// Apply the focus-follows-pointer policy once the seek bar has been drawn
    /// this frame (only it can report the track id and its hover state).
    pub fn settle_focus(
        &mut self,
        ctx: &egui::Context,
        facts: InputFacts,
        hovering_track: bool,
        track: Option<egui::Id>,
    ) {
        let action = self.panel_focus.update(FocusInput {
            pointer_in_panel: facts.pointer_in_panel,
            hovering_track,
            keyboard_navigation: facts.keyboard_navigation,
            text_input: ctx.egui_wants_keyboard_input(),
            focused: ctx.memory(|memory| memory.focused()),
            track,
        });
        match action {
            PanelFocusAction::Focus(id) => {
                ctx.memory_mut(|memory| memory.request_focus(id));
            }
            PanelFocusAction::Surrender(id) => {
                ctx.memory_mut(|memory| memory.surrender_focus(id));
            }
            PanelFocusAction::None => {}
        }
    }
}

fn tab_pressed(input: &egui::InputState) -> bool {
    input.events.iter().any(|event| {
        matches!(
            event,
            egui::Event::Key {
                key: egui::Key::Tab,
                pressed: true,
                ..
            }
        )
    })
}

/// Consume at most one bound media shortcut (most specific first) and return
/// its action id. Called once per frame before widgets, so a widget never sees
/// a key already used by a global action.
pub fn take_shortcut(ctx: &egui::Context, settings: &Settings, blocked: bool) -> Option<String> {
    // Only typing owns the keys. Any other focused widget (a button, the
    // menu bar after a click, ...) must not silence every shortcut - that
    // made them all dead once something had been clicked.
    if blocked || ctx.text_edit_focused() {
        return None;
    }
    let mut candidates: Vec<(String, KeySpec)> = Vec::new();
    // Every action bound in the table (plus user overrides): no separate
    // whitelist that could drift from the single source of truth.
    for (id, specs) in shortcuts::bindings_with_overrides(settings) {
        for spec in specs {
            candidates.push((id.clone(), spec));
        }
    }
    // More specific shortcuts first: Shift+J must win over J.
    candidates.sort_by_key(|(_, spec)| Reverse(spec.modifiers.len()));
    for (id, spec) in candidates {
        let Some(key) = egui::Key::from_name(&spec.key) else {
            continue;
        };
        if ctx.input_mut(|input| input.consume_key(modifiers_from_spec(&spec), key)) {
            return Some(id);
        }
    }
    None
}

/// Convert a parsed shortcut into egui modifiers.
fn modifiers_from_spec(spec: &KeySpec) -> egui::Modifiers {
    let mut modifiers = egui::Modifiers::NONE;
    for modifier in &spec.modifiers {
        match modifier.as_str() {
            "Ctrl" => {
                modifiers.ctrl = true;
                modifiers.command = true;
            }
            "Alt" => modifiers.alt = true,
            "Shift" => modifiers.shift = true,
            "Meta" => {
                modifiers.mac_cmd = true;
                modifiers.command = true;
            }
            _ => {}
        }
    }
    modifiers
}

/// Whether a widget inside `panel` currently owns keyboard focus. Hiding the
/// panel then would yank focus away from a control the user is navigating.
pub fn panel_has_focus(ctx: &egui::Context, panel: Option<egui::Rect>) -> bool {
    let (Some(id), Some(panel)) = (ctx.memory(|memory| memory.focused()), panel) else {
        return false;
    };
    ctx.read_response(id)
        .is_some_and(|response| panel.contains_rect(response.rect))
}

/// Tracks the window position frame to frame to detect a native window move.
///
/// It must always store the current rect: the geometry persisted for the next
/// launch intentionally keeps the *normal* (unmaximized) rect, so comparing
/// against that made every frame look like a move while maximized - and the
/// pointer reset killed every click in the title bar.
#[derive(Debug, Default)]
struct WindowMoveTracker {
    last_outer: Option<egui::Rect>,
}

impl WindowMoveTracker {
    /// Returns true when the window moved since the previous call while a
    /// pointer button was held (the window manager then swallowed the release).
    fn update(&mut self, outer: Option<egui::Rect>, pointer_down: bool) -> bool {
        let moved = window_position_changed(self.last_outer, outer);
        if outer.is_some() {
            self.last_outer = outer;
        }
        moved && pointer_down
    }
}

/// Whether the window actually moved between two frames (position only,
/// tolerant to sub-pixel noise). A resize does not count.
fn window_position_changed(previous: Option<egui::Rect>, current: Option<egui::Rect>) -> bool {
    match (previous, current) {
        (Some(previous), Some(current)) => (current.min - previous.min).length() > 0.5,
        _ => false,
    }
}

/// Everything the focus-follows-pointer policy reads this frame.
#[derive(Debug, Clone, Copy)]
struct FocusInput {
    /// The pointer is inside the control panel.
    pointer_in_panel: bool,
    /// The pointer is over the seek bar itself.
    hovering_track: bool,
    /// Tab was pressed: keyboard navigation owns the focus.
    keyboard_navigation: bool,
    /// A text edit wants the keyboard: never steal it.
    text_input: bool,
    /// Widget that currently owns the keyboard focus.
    focused: Option<egui::Id>,
    /// The seek bar's widget id (the panel's keyboard target).
    track: Option<egui::Id>,
}

/// What to do with the keyboard focus this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelFocusAction {
    None,
    Focus(egui::Id),
    Surrender(egui::Id),
}

/// Focus-follows-pointer policy: hovering the panel takes the keyboard focus;
/// leaving gives back only that hover focus, never a focus obtained with Tab
/// or a click.
#[derive(Debug, Default, Clone, Copy)]
struct PanelFocus {
    hover_focused: bool,
}

impl PanelFocus {
    fn update(&mut self, input: FocusInput) -> PanelFocusAction {
        if input.keyboard_navigation {
            self.hover_focused = false;
        }
        let Some(track) = input.track else {
            return PanelFocusAction::None;
        };
        // Hovering the panel is enough when nothing owns the focus; hovering
        // the bar itself may also take it from another widget.
        let can_take = input.pointer_in_panel
            && input.focused != Some(track)
            && !input.text_input
            && (input.hovering_track || input.focused.is_none());
        if can_take {
            self.hover_focused = true;
            return PanelFocusAction::Focus(track);
        }
        if !input.pointer_in_panel && self.hover_focused {
            self.hover_focused = false;
            if input.focused == Some(track) {
                return PanelFocusAction::Surrender(track);
            }
        }
        PanelFocusAction::None
    }

    /// Forget the hover focus (the pointer state was reset, e.g. after a
    /// native window move).
    fn reset(&mut self) {
        self.hover_focused = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn focus_id(n: u64) -> egui::Id {
        egui::Id::new(("focus-test", n))
    }

    fn focus_input(track: egui::Id) -> FocusInput {
        FocusInput {
            pointer_in_panel: true,
            hovering_track: false,
            keyboard_navigation: false,
            text_input: false,
            focused: None,
            track: Some(track),
        }
    }

    #[test]
    fn focus_follows_pointer_into_and_out_of_the_panel() {
        let mut focus = PanelFocus::default();
        let track = focus_id(1);
        let inside = focus_input(track);
        assert_eq!(focus.update(inside), PanelFocusAction::Focus(track));
        // While it stays focused nothing more happens.
        assert_eq!(
            focus.update(FocusInput {
                focused: Some(track),
                ..inside
            }),
            PanelFocusAction::None
        );
        // Leaving gives only the hover focus back.
        assert_eq!(
            focus.update(FocusInput {
                pointer_in_panel: false,
                focused: Some(track),
                ..inside
            }),
            PanelFocusAction::Surrender(track)
        );
    }

    #[test]
    fn tab_focus_is_never_given_back() {
        let mut focus = PanelFocus::default();
        let track = focus_id(1);
        let other = focus_id(2);
        let inside = focus_input(track);
        focus.update(inside);
        // Tab moves the focus elsewhere: leaving the panel must not steal it.
        focus.update(FocusInput {
            keyboard_navigation: true,
            focused: Some(other),
            ..inside
        });
        assert_eq!(
            focus.update(FocusInput {
                pointer_in_panel: false,
                focused: Some(other),
                ..inside
            }),
            PanelFocusAction::None
        );
    }

    #[test]
    fn text_input_is_respected_but_hovering_the_bar_takes_focus() {
        let mut focus = PanelFocus::default();
        let track = focus_id(1);
        let other = focus_id(2);
        let typing = FocusInput {
            text_input: true,
            focused: Some(other),
            ..focus_input(track)
        };
        assert_eq!(focus.update(typing), PanelFocusAction::None);
        // Hovering the bar itself may take focus from another widget.
        assert_eq!(
            focus.update(FocusInput {
                text_input: false,
                hovering_track: true,
                ..typing
            }),
            PanelFocusAction::Focus(track)
        );
    }

    #[test]
    fn window_move_detection_compares_positions() {
        let a = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(800.0, 600.0));
        let moved = egui::Rect::from_min_size(egui::pos2(110.0, 25.0), egui::vec2(800.0, 600.0));
        let resized = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(900.0, 600.0));
        assert!(window_position_changed(Some(a), Some(moved)));
        assert!(!window_position_changed(Some(a), Some(resized)));
        assert!(!window_position_changed(Some(a), Some(a)));
        assert!(!window_position_changed(None, Some(a)));
    }

    #[test]
    fn window_move_tracker_does_not_reset_every_frame_when_maximized() {
        // Regression: the persisted geometry keeps the NORMAL rect while
        // maximized, so comparing against it made every frame look like a
        // move and the pointer reset killed all title-bar clicks.
        let normal = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(800.0, 600.0));
        let maximized =
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1920.0, 1080.0));
        let mut tracker = WindowMoveTracker::default();
        assert!(!tracker.update(Some(normal), true), "first frame: no previous rect");
        assert!(!tracker.update(Some(normal), true), "no movement");
        // A real move while the button is held triggers the reset once.
        let moved = egui::Rect::from_min_size(egui::pos2(140.0, 120.0), egui::vec2(800.0, 600.0));
        assert!(tracker.update(Some(moved), true));
        assert!(!tracker.update(Some(moved), true), "no repeat after the move");
        // Maximizing changes the rect once...
        assert!(tracker.update(Some(maximized), true));
        // ...but afterwards the same maximized rect must never reset again.
        for _ in 0..5 {
            assert!(
                !tracker.update(Some(maximized), true),
                "a maximized window must not look like a move every frame"
            );
        }
        // With the button up nothing is ever reset.
        assert!(!tracker.update(Some(normal), false));
    }

    #[test]
    fn keyboard_focus_is_located_in_its_panel() {
        let ctx = egui::Context::default();
        let mut widget_rect = egui::Rect::NOTHING;
        // Focus takes effect on the next pass.
        for _ in 0..3 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let response =
                    ui.allocate_response(egui::vec2(100.0, 20.0), egui::Sense::click());
                widget_rect = response.rect;
                response.request_focus();
            });
            output.textures_delta.clear();
        }
        assert!(panel_has_focus(&ctx, Some(widget_rect)));
        assert!(!panel_has_focus(
            &ctx,
            Some(egui::Rect::from_min_size(
                egui::pos2(500.0, 500.0),
                egui::vec2(10.0, 10.0)
            ))
        ));
        assert!(!panel_has_focus(&ctx, None));
    }

    #[test]
    fn media_shortcuts_are_consumed_most_specific_first() {
        let ctx = egui::Context::default();
        let mut settings = Settings::with_defaults();
        // "J" and "Shift+J" are both bound: the shifted one must win.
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
        // Save Playlist has no default shortcut: a recorded one must be
        // consumed by the global layer, like every other action.
        let ctx = egui::Context::default();
        let mut settings = Settings::with_defaults();
        settings.set("shortcuts/file.savePlaylist", "Ctrl+S");
        let spec = shortcuts::parse("Ctrl+S").unwrap().remove(0);
        let modifiers = modifiers_from_spec(&spec);
        let mut taken = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::S,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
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
    fn shortcuts_are_blocked_by_dialogs_and_text_input() {
        let ctx = egui::Context::default();
        let settings = Settings::with_defaults();
        assert_eq!(take_shortcut(&ctx, &settings, true), None);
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
}
