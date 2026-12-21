//! Tests for `src/ui/transport_panel`.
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
    assert_eq!(
        crate::ui::playlist_panel::next_repeat(RepeatMode::Off),
        RepeatMode::All
    );
    assert_eq!(
        crate::ui::playlist_panel::next_repeat(RepeatMode::All),
        RepeatMode::One
    );
    assert_eq!(
        crate::ui::playlist_panel::next_repeat(RepeatMode::One),
        RepeatMode::Off
    );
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
