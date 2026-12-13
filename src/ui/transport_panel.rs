//! Transport controls (play/pause, prev/next, seek ±, speed, volume, mute,
//! repeat, shuffle, stop) built from action metadata.

use egui;

use crate::actions::{self, CheckableState};

const BUTTONS: &[&str] = &[
    "playback.previous",
    "playback.playPause",
    "playback.next",
    "playback.stop",
    "playback.seekMinus10",
    "playback.seekPlus10",
    "playback.repeatAll",
    "playback.shuffle",
    "audio.mute",
];

pub fn transport_panel(state: &mut CheckableState, ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        for id in BUTTONS {
            let Some(action) = actions::metadata(id) else {
                continue;
            };
            if let Some(mut checked) = state.get(id) {
                if ui.toggle_value(&mut checked, action.label).clicked() {
                    actions::dispatch(id, state, checked);
                }
            } else if ui.button(action.label).clicked() {
                actions::dispatch(id, state, true);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_transport_buttons_have_metadata() {
        for id in BUTTONS {
            assert!(actions::metadata(id).is_some(), "missing metadata for {id}");
        }
    }
}
