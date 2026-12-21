//! Single entry point for per-frame input normalization and UI event policy.
//!
//! egui is the event framework of the app - this module does not re-route raw
//! events. What it owns is every cross-cutting decision about what the frame's
//! pointer/keyboard state *means* for VidCraft, so features never patch input
//! state on their own:
//!
//! - native window moves (the window manager swallows the pointer release);
//! - focus-follows-pointer over the control panel.
//!
//! Everything here is a plain struct or pure function, unit-testable headless.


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
#[path = "tests/input_flow.rs"]
mod tests;
