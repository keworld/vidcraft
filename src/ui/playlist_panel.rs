//! Playlist dock (port of `PlaylistView`): list with filter, sort menu,
//! repeat cycle, add/remove/clear/save/load and drag reorder.
//!
//! The panel owns view state and mutates the model directly; requests that
//! need the app (playback, file dialogs, persistence) are returned.

use egui;

use crate::playlist::order::{PlaybackOrder, RepeatMode};
use crate::playlist::{Playlist, SortMode};

/// Height of one playlist row.
const ROW_HEIGHT: f32 = 20.0;

/// Requests the app handles after the panel ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaylistRequest {
    /// Start playing the item at this index.
    Play(usize),
    /// Open the add-files dialog.
    AddFiles,
    /// Open the save-playlist dialog.
    Save,
    /// Open the load-playlist dialog.
    Load,
    /// Hide the playlist dock (the header's close button).
    Hide,
    /// Repeat/shuffle changed: persist and sync the action state.
    Persist,
}

/// View-local state of the panel (kept across frames by the app).
#[derive(Debug)]
pub struct PlaylistPanelState {
    pub filter: String,
    pub selected: Option<usize>,
    pub sort_mode: SortMode,
    pub sort_ascending: bool,
    /// Collapsed to a narrow strip on the right edge (toggle button).
    pub collapsed: bool,
}

impl Default for PlaylistPanelState {
    fn default() -> Self {
        Self {
            filter: String::new(),
            selected: None,
            sort_mode: SortMode::Name,
            sort_ascending: true,
            collapsed: false,
        }
    }
}

/// Label of the repeat button (Off / Playlist / Current, as the source).
pub fn repeat_label(mode: RepeatMode) -> &'static str {
    match mode {
        RepeatMode::Off => "Repeat: Off",
        RepeatMode::All => "Repeat: Playlist",
        RepeatMode::One => "Repeat: Current",
    }
}

/// The next repeat mode of the button cycle (Off -> All -> One -> Off).
pub fn next_repeat(mode: RepeatMode) -> RepeatMode {
    match mode {
        RepeatMode::Off => RepeatMode::All,
        RepeatMode::All => RepeatMode::One,
        RepeatMode::One => RepeatMode::Off,
    }
}

/// Icon of the repeat button: the "1" variant in Repeat One.
pub fn repeat_icon(mode: RepeatMode) -> &'static str {
    match mode {
        RepeatMode::Off | RepeatMode::All => "repeat",
        RepeatMode::One => "repeat-1",
    }
}

fn matches_filter(playlist: &Playlist, index: usize, filter: &str) -> bool {
    if filter.is_empty() {
        return true;
    }
    let Some(item) = playlist.item_at(index) else {
        return false;
    };
    let needle = filter.to_lowercase();
    item.title.to_lowercase().contains(&needle) || item.path.to_lowercase().contains(&needle)
}

/// Insertion index for a drag at `pointer_y`, given only the laid-out rows.
/// With virtualization these are the visible rows, so below them the target
/// is the row after the last visible one, not the playlist length.
fn drop_target(row_rects: &[(usize, egui::Rect)], pointer_y: f32) -> usize {
    row_rects
        .iter()
        .find(|(_, rect)| pointer_y < rect.center().y)
        .map(|(index, _)| *index)
        .unwrap_or_else(|| row_rects.last().map_or(0, |(index, _)| index + 1))
}

/// Draw the playlist dock inside the given UI.
pub fn playlist_panel(
    ui: &mut egui::Ui,
    playlist: &mut Playlist,
    order: &mut PlaybackOrder,
    state: &mut PlaylistPanelState,
) -> Vec<PlaylistRequest> {
    let mut requests = Vec::new();

    // Collapsed to a strip: only the expand button remains.
    if state.collapsed {
        if crate::ui::icons::icon_button(ui, "chevron-left", 26.0, "Expand playlist", false)
            .clicked()
        {
            state.collapsed = false;
        }
        return requests;
    }

    // Header: close on the far right, collapse next to it.
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Playlist").strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if crate::ui::icons::icon_button(ui, "x", 26.0, "Hide playlist", false).clicked() {
                requests.push(PlaylistRequest::Hide);
            }
            if crate::ui::icons::icon_button(ui, "chevron-right", 26.0, "Collapse playlist", false)
                .clicked()
            {
                state.collapsed = true;
            }
        });
    });

    ui.horizontal_wrapped(|ui| {
        if crate::ui::icons::icon_button(
            ui,
            repeat_icon(order.repeat_mode()),
            26.0,
            repeat_label(order.repeat_mode()),
            order.repeat_mode() != RepeatMode::Off,
        )
        .clicked()
        {
            order.set_repeat_mode(next_repeat(order.repeat_mode()));
            requests.push(PlaylistRequest::Persist);
        }

        let sort = crate::ui::icons::icon_button(ui, "arrow-up-down", 26.0, "Sort playlist", false);
        egui::Popup::menu(&sort).show(|ui| {
            for (mode, label) in [
                (SortMode::Name, "Name"),
                (SortMode::Size, "Size"),
                (SortMode::Creation, "Creation time"),
            ] {
                if ui.selectable_label(state.sort_mode == mode, label).clicked() {
                    state.sort_mode = mode;
                    let _ = playlist.sort_items(mode, state.sort_ascending);
                    ui.close();
                }
            }
            ui.separator();
            for (ascending, label) in [(true, "Ascending"), (false, "Descending")] {
                if ui
                    .selectable_label(state.sort_ascending == ascending, label)
                    .clicked()
                {
                    state.sort_ascending = ascending;
                    let _ = playlist.sort_items(state.sort_mode, ascending);
                    ui.close();
                }
            }
            ui.separator();
            let mut shuffle = order.shuffle();
            if ui.checkbox(&mut shuffle, "Shuffle playback").changed() {
                order.set_shuffle(shuffle);
                requests.push(PlaylistRequest::Persist);
            }
        });

        if crate::ui::icons::icon_button(ui, "trash", 26.0, "Clear playlist", false).clicked() {
            playlist.clear();
        }
        if crate::ui::icons::icon_button(ui, "plus", 26.0, "Add files", false).clicked() {
            requests.push(PlaylistRequest::AddFiles);
        }
        if crate::ui::icons::icon_button(ui, "save", 26.0, "Save playlist", false).clicked() {
            requests.push(PlaylistRequest::Save);
        }
        if crate::ui::icons::icon_button(ui, "folder-open", 26.0, "Load playlist", false).clicked()
        {
            requests.push(PlaylistRequest::Load);
        }
    });

    ui.add(
        egui::TextEdit::singleline(&mut state.filter)
            .hint_text("Filter playlist")
            .desired_width(f32::INFINITY),
    );

    let current = playlist.current_index();
    let visible: Vec<usize> = (0..playlist.len())
        .filter(|index| matches_filter(playlist, *index, &state.filter))
        .collect();
    let mut row_rects: Vec<(usize, egui::Rect)> = Vec::new();
    let mut play: Option<usize> = None;
    let mut remove: Option<usize> = None;

    // Reserve the footer row so the list never grows past the panel (an
    // overflowing panel would push its separator into the control panel).
    let footer_height = 32.0;
    let list_height = (ui.available_height() - footer_height).max(40.0);
    let (_, dropped) = ui
        .allocate_ui(egui::Vec2::new(ui.available_width(), list_height), |ui| {
            ui.dnd_drop_zone::<usize, _>(egui::Frame::NONE, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show_rows(ui, ROW_HEIGHT, visible.len(), |ui, row_range| {
                        if visible.is_empty() {
                            ui.label(
                                egui::RichText::new(if playlist.is_empty() {
                                    "Playlist is empty"
                                } else {
                                    "No items match the filter"
                                })
                                .color(ui.visuals().weak_text_color()),
                            );
                            return;
                        }
                        // Only the rows inside the scroll viewport are laid
                        // out: a 10k-item playlist costs O(visible), not O(n).
                        for row in row_range {
                            let index = visible[row];
                            let Some(item) = playlist.item_at(index) else {
                                continue;
                            };
                            let (rect, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), ROW_HEIGHT),
                                egui::Sense::hover(),
                            );
                            let id = egui::Id::new(("playlist-item", item.id));
                            // Click-and-drag: a click selects, a double click plays
                            // and a drag reorders, with the normal cursor.
                            let response = ui.interact(rect, id, egui::Sense::click_and_drag());
                            response.dnd_set_drag_payload(index);
                            if response.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    2.0,
                                    ui.visuals().widgets.hovered.weak_bg_fill,
                                );
                            }
                            if state.selected == Some(index) {
                                ui.painter().rect_filled(
                                    rect,
                                    2.0,
                                    ui.visuals().selection.bg_fill.gamma_multiply(0.35),
                                );
                            }
                            let color = if current == Some(index) {
                                ui.visuals().selection.bg_fill
                            } else {
                                ui.visuals().text_color()
                            };
                            let font = if current == Some(index) {
                                crate::fonts::semibold(12.5)
                            } else {
                                egui::FontId::proportional(12.5)
                            };
                            ui.painter().text(
                                rect.left_center() + egui::vec2(6.0, 0.0),
                                egui::Align2::LEFT_CENTER,
                                &item.title,
                                font,
                                color,
                            );
                            if response.clicked() {
                                state.selected = Some(index);
                            }
                            if response.double_clicked() {
                                play = Some(index);
                            }
                            let path = item.path.clone();
                            response.context_menu(|ui| {
                                if ui.button("Play").clicked() {
                                    play = Some(index);
                                    ui.close();
                                }
                                if ui.button("Remove").clicked() {
                                    remove = Some(index);
                                    ui.close();
                                }
                                if ui.button("Copy path").clicked() {
                                    ui.ctx().copy_text(path.clone());
                                    ui.close();
                                }
                            });
                            row_rects.push((index, rect));
                        }
                    });
            })
        })
        .inner;

    if let Some(from) = dropped.map(|index| *index) {
        if let Some(pointer) = ui.ctx().pointer_interact_pos() {
            let target = drop_target(&row_rects, pointer.y);
            if target != from && target != from + 1 {
                let _ = playlist.move_rows(from, 1, target);
            }
        }
    }

    if let Some(index) = remove {
        let _ = playlist.remove_rows(index, 1);
        state.selected = None;
    }
    if let Some(index) = play {
        requests.push(PlaylistRequest::Play(index));
    }

    ui.separator();
    ui.label(
        egui::RichText::new(format!(
            "{} item{}",
            playlist.len(),
            if playlist.len() == 1 { "" } else { "s" }
        ))
        .small()
        .color(ui.visuals().weak_text_color()),
    );

    requests
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeat_cycles_like_the_source_button() {
        assert_eq!(next_repeat(RepeatMode::Off), RepeatMode::All);
        assert_eq!(next_repeat(RepeatMode::All), RepeatMode::One);
        assert_eq!(next_repeat(RepeatMode::One), RepeatMode::Off);
        assert_eq!(repeat_label(RepeatMode::All), "Repeat: Playlist");
    }

    #[test]
    fn repeat_icon_uses_the_one_variant_only_for_repeat_one() {
        assert_eq!(repeat_icon(RepeatMode::Off), "repeat");
        assert_eq!(repeat_icon(RepeatMode::All), "repeat");
        assert_eq!(repeat_icon(RepeatMode::One), "repeat-1");
    }

    #[test]
    fn panel_runs_headless_and_reports_no_requests() {
        let ctx = egui::Context::default();
        let mut playlist = Playlist::new();
        playlist.append_item("/media/a.mp4", "", None);
        let mut order = PlaybackOrder::new(1);
        let mut state = PlaylistPanelState::default();
        let mut requests = Vec::new();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            requests = playlist_panel(ui, &mut playlist, &mut order, &mut state);
        });
        output.textures_delta.clear();
        assert!(requests.is_empty());

        // Collapsed to a strip it draws only the expand button.
        state.collapsed = true;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            requests = playlist_panel(ui, &mut playlist, &mut order, &mut state);
        });
        output.textures_delta.clear();
        assert!(requests.is_empty());
    }

    #[test]
    fn filter_matches_title_and_path_case_insensitively() {
        let mut playlist = Playlist::new();
        playlist.append_item("/media/Holiday.mp4", "", None);
        playlist.append_item("/media/work.mp4", "", None);
        assert!(matches_filter(&playlist, 0, "holi"));
        assert!(matches_filter(&playlist, 0, "/MEDIA/"));
        assert!(!matches_filter(&playlist, 1, "holiday"));
        assert!(matches_filter(&playlist, 1, ""));
    }

    #[test]
    fn drop_target_uses_the_visible_rows() {
        let row = |index: usize, y: f32| {
            (
                index,
                egui::Rect::from_min_size(egui::pos2(0.0, y), egui::vec2(10.0, 20.0)),
            )
        };
        let rows = vec![row(100, 0.0), row(101, 20.0), row(102, 40.0)];
        assert_eq!(drop_target(&rows, 5.0), 100);
        assert_eq!(drop_target(&rows, 25.0), 101);
        assert_eq!(drop_target(&rows, 100.0), 103);
        assert_eq!(drop_target(&[], 10.0), 0);
    }

    /// Performance probe (Phase 10): lays out a 10 000-item playlist.
    /// Run: cargo test --release playlist_layout_benchmark -- --ignored --nocapture
    #[test]
    #[ignore = "performance benchmark"]
    fn playlist_layout_benchmark_10k() {
        use std::time::Instant;
        let mut playlist = Playlist::new();
        for index in 0..10_000 {
            let _ = playlist.append_item(&format!("/tmp/clip{index}.mp4"), "", None);
        }
        let mut order = PlaybackOrder::new(1);
        let mut state = PlaylistPanelState::default();
        let ctx = egui::Context::default();
        let mut times = Vec::new();
        for frame in 0..12 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 800.0),
                )),
                ..Default::default()
            };
            let start = Instant::now();
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(400.0);
                let _ = playlist_panel(ui, &mut playlist, &mut order, &mut state);
            });
            output.textures_delta.clear();
            if frame >= 2 {
                times.push(start.elapsed().as_secs_f64() * 1000.0);
            }
        }
        let mut sorted = times;
        sorted.sort_by(|a, b| a.total_cmp(b));
        println!(
            "playlist 10k rows: p50={:.2} ms p95={:.2} ms max={:.2} ms",
            crate::perf::percentile(&sorted, 0.5),
            crate::perf::percentile(&sorted, 0.95),
            sorted.last().copied().unwrap_or(0.0)
        );
    }
}
