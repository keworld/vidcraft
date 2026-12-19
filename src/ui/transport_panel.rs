//! Transport controls (play/pause, prev/next, seek ±, speed, volume, mute,
//! repeat, shuffle, stop) built from action metadata and drawn with the
//! PhotoCraft-style SVG icon set.
//!
//! Control panel layout (user-approved): one row with
//! `[previous | Play/Pause | Next | Stop | Rewind | Repeat | Shuffle]`,
//! optionally followed by the resume offer `[Watch from start (mm:ss)]`, a
//! flexible gap, then `[Mute | volume slider]`. The row wraps instead of
//! overflowing when the panel is narrow (layout space contract).

use egui::{self, Vec2};

use crate::actions::{self, CheckableState, RepeatMode};
use crate::ui::icons;

/// Buttons left of the gap, in the approved control-panel order.
const LEADING: &[&str] = &[
    "playback.previous",
    "playback.playPause",
    "playback.next",
    "playback.stop",
    "playback.seekMinus10",
    "playback.seekPlus10",
    "playback.repeatAll",
    "playback.shuffle",
];

/// Width of the volume slider.
const VOLUME_WIDTH: f32 = 110.0;
/// Volume change of one wheel notch over the slider.
const VOLUME_STEP: i32 = 5;

/// What the control panel changed this frame, so the app can drive the
/// player and persist the settings.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TransportChanges {
    /// Live volume from the slider (apply to the player).
    pub volume: Option<i32>,
    /// The slider was released (persist the volume).
    pub volume_committed: bool,
    /// Mute was toggled to this value (apply to the player).
    pub mute: Option<bool>,
    /// The resume offer was accepted: seek back to the start.
    pub start_over: bool,
}

fn is_active(id: &str, state: &CheckableState) -> bool {
    match id {
        "playback.repeatAll" => state.repeat != RepeatMode::Off,
        "playback.shuffle" => state.shuffle,
        "audio.mute" => state.mute,
        _ => false,
    }
}

fn tooltip(action: &actions::Action) -> String {
    match action.shortcut {
        Some(shortcut) => format!("{} ({shortcut})", action.label),
        None => action.label.to_string(),
    }
}

/// Volume after `notches` wheel notches (positive turns it up).
pub fn wheel_volume(volume: i32, notches: i32) -> i32 {
    (volume + notches * VOLUME_STEP).clamp(0, 100)
}

/// The volume slider, drawn like the seek bar: same 6 px groove and accent
/// elapsed part, but no round handle. Returns the response and the new
/// volume when the pointer changed it.
fn volume_slider(ui: &mut egui::Ui, volume: i32) -> Option<(egui::Response, i32)> {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(VOLUME_WIDTH, 22.0), egui::Sense::drag());
    let mut fraction = volume.clamp(0, 100) as f32 / 100.0;
    let mut changed = false;
    if response.dragged() || response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            fraction = ((pos.x - rect.min.x) / rect.width()).clamp(0.0, 1.0);
            changed = true;
        }
    } else if response.hovered() {
        // One wheel notch adjusts the volume by VOLUME_STEP (whole notches
        // are accumulated in `wheel::notches`, so smooth trackpad deltas
        // don't multiply the step).
        let notches = crate::ui::wheel::notches(ui, response.id);
        if notches != 0 {
            fraction = wheel_volume(volume, notches) as f32 / 100.0;
            changed = true;
        }
    }
    crate::ui::seek_bar::paint_groove(ui.painter(), rect, fraction);
    let value = (fraction * 100.0).round() as i32;
    let response = response.on_hover_text(format!("Volume: {value}%"));
    changed.then_some((response, value))
}

/// Draw the transport row. `resume_offer` is the remembered position, shown
/// as a "Watch from start (mm:ss)" button right after Shuffle: it shares the
/// row, so appearing never changes the control panel height.
pub fn transport_panel(
    state: &mut CheckableState,
    ui: &mut egui::Ui,
    playing: bool,
    volume: i32,
    resume_offer: Option<f64>,
) -> TransportChanges {
    let mut changes = TransportChanges::default();
    // Wrapped, never overflowing: when the panel is narrow the row grows in
    // height instead of painting outside its region (layout space contract).
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for id in LEADING {
            let Some(action) = actions::metadata(id) else {
                continue;
            };
            // The repeat button shows the whole repeat mode: plain icon for
            // playlist repeat, "1" in the middle for repeat current.
            let icon = if *id == "playback.repeatAll" && state.repeat == RepeatMode::One {
                "repeat-1"
            } else {
                icons::action_icon(id, playing, state.mute)
            };
            let response = icons::icon_button(ui, icon, 30.0, &tooltip(action), is_active(id, state));
            if response.clicked() {
                if *id == "playback.repeatAll" {
                    match crate::ui::playlist_panel::next_repeat(state.repeat) {
                        RepeatMode::Off => actions::dispatch("playback.repeatOff", state, true),
                        RepeatMode::One => actions::dispatch("playback.repeatOne", state, true),
                        RepeatMode::All => actions::dispatch("playback.repeatAll", state, true),
                    }
                } else if let Some(mut checked) = state.get(id) {
                    checked = !checked;
                    actions::dispatch(id, state, checked);
                } else {
                    actions::dispatch(id, state, true);
                }
            }
            if *id == "playback.shuffle" {
                if let Some(position) = resume_offer {
                    let label = format!(
                        "Watch from start ({})",
                        crate::ui::seek_bar::format_time_fixed(position)
                    );
                    if ui.button(label).clicked() {
                        changes.start_over = true;
                    }
                }
            }
        }

        // Right side: Mute then the volume slider. The spacer keeps both at
        // the right edge while the slider stays left-to-right (a
        // right-to-left layout would reverse its direction).
        const MUTE_WIDTH: f32 = 30.0;
        let right_width = MUTE_WIDTH + ui.spacing().item_spacing.x + VOLUME_WIDTH;
        // `available_width()` is the whole line in a wrapped layout: use the
        // space actually left after the cursor, or the spacer would push the
        // right group onto a new line and make the row wider than its region.
        let remaining = ui.max_rect().right() - ui.cursor().min.x;
        ui.add_space((remaining - right_width).max(0.0));

        let mute = icons::icon_button(
            ui,
            icons::action_icon("audio.mute", playing, state.mute),
            MUTE_WIDTH,
            "Mute",
            state.mute,
        );
        if mute.clicked() {
            let next = !state.mute;
            actions::dispatch("audio.mute", state, next);
            changes.mute = Some(next);
        }

        if let Some((response, value)) = volume_slider(ui, volume) {
            changes.volume = Some(value);
            if !response.dragged() {
                changes.volume_committed = true;
            }
            if response.drag_stopped() {
                changes.volume_committed = true;
            }
        }
    });
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_transport_buttons_have_metadata() {
        for id in LEADING {
            assert!(actions::metadata(id).is_some(), "missing metadata for {id}");
        }
        assert!(actions::metadata("audio.mute").is_some());
    }

    #[test]
    fn toggle_states_are_reflected() {
        let mut state = CheckableState::new();
        assert!(!is_active("playback.repeatAll", &state));
        state.repeat = RepeatMode::All;
        assert!(is_active("playback.repeatAll", &state));
        // Repeat current also highlights the repeat button.
        state.repeat = RepeatMode::One;
        assert!(is_active("playback.repeatAll", &state));
        assert!(!is_active("playback.playPause", &state));
    }

    #[test]
    fn repeat_cycles_off_playlist_current() {
        assert_eq!(crate::ui::playlist_panel::next_repeat(RepeatMode::Off), RepeatMode::All);
        assert_eq!(crate::ui::playlist_panel::next_repeat(RepeatMode::All), RepeatMode::One);
        assert_eq!(crate::ui::playlist_panel::next_repeat(RepeatMode::One), RepeatMode::Off);
    }

    #[test]
    fn wheel_changes_volume_by_step_and_clamps() {
        assert_eq!(wheel_volume(50, 1), 55);
        assert_eq!(wheel_volume(50, -1), 45);
        assert_eq!(wheel_volume(98, 1), 100);
        assert_eq!(wheel_volume(2, -1), 0);
        assert_eq!(wheel_volume(50, 0), 50);
        // Several notches in one frame apply once each, still clamped.
        assert_eq!(wheel_volume(50, 3), 65);
    }

    /// The row wraps inside a narrow region instead of painting outside it:
    /// the layout space contract holds even below the old ~415 px minimum.
    #[test]
    fn the_transport_row_wraps_instead_of_overflowing() {
        let ctx = egui::Context::default();
        let mut state = CheckableState::new();
        // The unbreakable floor is the widest item (the volume slider).
        for width in [110.0, 120.0, 200.0] {
            let mut area_rect = egui::Rect::NOTHING;
            for _ in 0..2 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(400.0, 400.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        let area = egui::Area::new(egui::Id::new("probe"))
                            .fixed_pos(egui::Pos2::ZERO)
                            .show(ui.ctx(), |ui| {
                                ui.set_width(width);
                                transport_panel(&mut state, ui, false, 50, None);
                            });
                        area_rect = area.response.rect;
                    },
                );
                output.textures_delta.clear();
            }
            assert!(
                area_rect.width() <= width + 1.0,
                "width={width}: area={area_rect:?}"
            );
        }
    }

    #[test]
    fn changes_default_to_nothing() {
        assert_eq!(
            TransportChanges::default(),
            TransportChanges {
                volume: None,
                volume_committed: false,
                mute: None,
                start_over: false,
            }
        );
    }
}
