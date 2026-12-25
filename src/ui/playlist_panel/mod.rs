//! Playlist dock (port of `PlaylistView`): preview grid with filter, sort
//! menu, repeat cycle, add/remove/clear/save/load and drag reorder.
//!
//! The panel owns view state and mutates the model directly; requests that
//! need the app (playback, file dialogs, persistence) are returned.
//!
//! Split by responsibility: [`grid`] (cell metrics, one-cell drawing, remove
//! button) and [`captions`] (caption layout cache); this module owns the panel
//! state, the action row, the filter and the requests.

use crate::playlist::order::{PlaybackOrder, RepeatMode};
use crate::playlist::{Playlist, SortMode};
use crate::storyboard::preview::{HoverImage, HoveredItem};

mod captions;
mod grid;
mod scroll;

use captions::CAPTION_BUDGET;
use grid::{
    cell_height, grid_columns, grid_drop_target, matches_filter, preview_capacity, CELL_SPACING,
};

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
pub struct PlaylistPanelState {
    pub filter: String,
    pub selected: Option<usize>,
    pub sort_mode: SortMode,
    pub sort_ascending: bool,
    /// Collapsed to a narrow strip on the right edge (toggle button).
    pub collapsed: bool,
    /// Narrowest width that still fits the action button row on one line
    /// (measured from the drawn row, applied by the app's panel).
    pub min_width: f32,
    /// Width of one preview cell; Ctrl+wheel over the grid changes it.
    pub preview_width: f32,
    /// Last zoom change, so the width is persisted only after the wheel stops.
    preview_changed_at: Option<std::time::Instant>,
    /// Preview textures of the grid (bounded LRU).
    textures: crate::ui::file_preview::ThumbnailCache,
    /// Filtered indices, valid for the stored (filter, playlist revision).
    visible_cache: Option<(String, u64, std::rc::Rc<Vec<usize>>)>,
    /// Laid-out captions by (item id, width bucket, current): resizing
    /// re-measures only when one of them changes.
    captions: std::collections::HashMap<(u64, u32, bool), std::sync::Arc<egui::Galley>>,
    /// Item under the pointer this frame (set here, read by the app to drive
    /// the hover preview).
    pub hovered: Option<HoveredItem>,
    /// Draw decorative film perforations over the item previews.
    pub filmstrip: bool,
    /// Filmstrip overlay textures by physical pixel size (one shape per cell).
    filmstrip_textures: std::collections::HashMap<(u32, u32), egui::TextureHandle>,
    /// Keyframe animation to draw over one item (set by the app).
    pub hover_image: Option<HoverImage>,
    /// Animate wheel scrolling of the grid (`playlist/smoothScroll`).
    pub smooth_scroll: bool,
    /// Offset animation while smooth scrolling.
    scroll: scroll::ScrollAnimation,
    /// Offset the scroll area showed last frame (points).
    last_offset: f32,
}

impl std::fmt::Debug for PlaylistPanelState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlaylistPanelState")
            .field("filter", &self.filter)
            .field("selected", &self.selected)
            .field("collapsed", &self.collapsed)
            .field("preview_width", &self.preview_width)
            .field("hovered", &self.hovered)
            .field("filmstrip", &self.filmstrip)
            .finish_non_exhaustive()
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

/// Draw the playlist dock inside the given UI.
pub fn playlist_panel(
    ui: &mut egui::Ui,
    playlist: &mut Playlist,
    order: &mut PlaybackOrder,
    state: &mut PlaylistPanelState,
    // Alpha of the Control Panel's overlay background, reused by the
    // per-item remove button.
    overlay_opacity: f32,
) -> Vec<PlaylistRequest> {
    let probe_started = std::time::Instant::now();
    let mut requests = Vec::new();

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

    // Plain horizontal: the app's panel never goes below `min_width`, so the
    // row never needs to wrap - and its natural width is what sets that min.
    let actions_row = ui.horizontal(|ui| {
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
                if ui
                    .selectable_label(state.sort_mode == mode, label)
                    .clicked()
                {
                    state.sort_mode = mode;
                    let _ = playlist.sort_items(mode, state.sort_ascending);
                    requests.push(PlaylistRequest::Persist);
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
                    requests.push(PlaylistRequest::Persist);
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
    // Content width of the row; the app adds the panel frame's margins so
    // the dock can never get narrower than the row needs.
    state.min_width = actions_row.response.rect.width();

    ui.add(
        egui::TextEdit::singleline(&mut state.filter)
            .hint_text("Filter playlist")
            .desired_width(f32::INFINITY),
    );

    let current = playlist.current_index();
    // The filtered list is rebuilt only when the filter or the playlist
    // changes: filtering 10k items every frame was a visible cost.
    let revision = playlist.revision();
    let visible: std::rc::Rc<Vec<usize>> = match &state.visible_cache {
        Some((filter, cached, visible)) if filter == &state.filter && *cached == revision => {
            visible.clone()
        }
        _ => {
            let visible: std::rc::Rc<Vec<usize>> = std::rc::Rc::new(
                (0..playlist.len())
                    .filter(|index| matches_filter(playlist, *index, &state.filter))
                    .collect(),
            );
            state.visible_cache = Some((state.filter.clone(), revision, visible.clone()));
            visible
        }
    };
    // Captions are cached per width bucket; drop them all if they pile up.
    state.trim_captions();
    // Spread the cost of newly exposed captions over frames instead of
    // paying for all of them in one.
    let caption_deadline = std::time::Instant::now() + CAPTION_BUDGET;
    let mut cells: Vec<(usize, egui::Rect)> = Vec::new();
    let mut play: Option<usize> = None;
    let mut remove: Option<usize> = None;
    let mut hovered: Option<HoveredItem> = None;

    // Reserve the footer row so the list never grows past the panel (an
    // overflowing panel would push its separator into the control panel).
    let footer_height = 32.0;
    let list_height = (ui.available_height() - footer_height).max(40.0);
    // Ctrl+wheel over the grid zooms the previews (the app persists the width
    // once the wheel stops). Own the wheel while zooming, so the list does not
    // scroll in the same frame.
    let list_rect = egui::Rect::from_min_size(
        ui.cursor().min,
        egui::vec2(ui.available_width(), list_height),
    );
    let pointer_over_list = ui
        .ctx()
        .pointer_hover_pos()
        .is_some_and(|pos| list_rect.contains(pos));
    let ctrl = ui.input(|input| input.modifiers.ctrl);
    if pointer_over_list && ctrl {
        let notches = crate::ui::wheel::notches(ui, egui::Id::new("playlist-preview-zoom"));
        if notches != 0 {
            ui.input_mut(|input| {
                input
                    .events
                    .retain(|event| !matches!(event, egui::Event::MouseWheel { .. }));
            });
            state.zoom_previews(notches, std::time::Instant::now());
        }
    }
    // Columns and cell size follow the width: resizing re-arranges the grid
    // and scales the previews. The small reserve is for the scrollbar.
    let grid_width = (ui.available_width() - 10.0).max(1.0);
    let cell_width = state.preview_width;
    let columns = grid_columns(grid_width, cell_width);
    // Fixed cell size: a resize only changes the column count.
    let height = cell_height(cell_width);
    // Keep every visible cell's texture: with a fixed 64, enlarging the dock
    // evicted cells still on screen and they blinked while being re-decoded.
    state
        .textures
        .reserve(preview_capacity(columns, list_height, height));
    let rows = visible.len().div_ceil(columns);
    // Smooth scrolling: own the wheel over the grid and animate the offset.
    // Off (or Ctrl held for zoom) leaves egui's stock behavior.
    let now = std::time::Instant::now();
    let content_height =
        rows as f32 * height + rows.saturating_sub(1) as f32 * ui.spacing().item_spacing.y;
    let max_offset = (content_height - list_height).max(0.0);
    if state.smooth_scroll && pointer_over_list && !ctrl {
        let delta = crate::ui::wheel::scroll_points(ui);
        if delta != 0.0 {
            state
                .scroll
                .wheel(delta, max_offset, state.last_offset, now);
            // Consumed: the scroll area must not apply the same notch again.
            ui.input_mut(|input| {
                input.smooth_scroll_delta.y = 0.0;
                input
                    .events
                    .retain(|event| !matches!(event, egui::Event::MouseWheel { .. }));
            });
        }
    }
    let animated_offset = state.scroll.step(now, max_offset);
    // Probe sub-timers: where a resize frame spends its time.
    let mut texture_us = 0u128;
    let mut elide_us = 0u128;
    let grid_started = std::time::Instant::now();
    let (zone, dropped) = ui
        .allocate_ui(egui::Vec2::new(ui.available_width(), list_height), |ui| {
            ui.dnd_drop_zone::<usize, _>(egui::Frame::NONE, |ui| {
                let mut scroll_area = egui::ScrollArea::vertical().auto_shrink([false, false]);
                if let Some(offset) = animated_offset {
                    scroll_area = scroll_area.vertical_scroll_offset(offset);
                }
                scroll_area.show_rows(ui, height, rows, |ui, row_range| {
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
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = CELL_SPACING;
                            for column in 0..columns {
                                let position = row * columns + column;
                                if position >= visible.len() {
                                    break;
                                }
                                let index = visible[position];
                                let Some(cell) = grid::draw_cell(
                                    ui,
                                    playlist,
                                    state,
                                    grid::CellLayout {
                                        index,
                                        width: cell_width,
                                        height,
                                        caption_deadline,
                                        overlay_opacity,
                                        current,
                                    },
                                ) else {
                                    continue;
                                };
                                texture_us += cell.texture_us;
                                elide_us += cell.elide_us;
                                if cell.play.is_some() {
                                    play = cell.play;
                                }
                                if cell.remove.is_some() {
                                    remove = cell.remove;
                                }
                                if cell.hovered.is_some() {
                                    hovered = cell.hovered;
                                }
                                cells.push((index, cell.rect));
                            }
                        });
                    }
                })
            })
        })
        .inner;
    state.hovered = hovered;
    // The offset the scroll area really shows: the user may have dragged the
    // scrollbar (their position wins over the animation).
    state.last_offset = zone.inner.state.offset.y;
    if let Some(offset) = animated_offset {
        if (state.last_offset - offset).abs() > 2.0 {
            state.scroll.cancel();
        } else if state.scroll.is_active() {
            ui.ctx().request_repaint();
        }
    }
    let grid_us = grid_started.elapsed().as_micros();

    if let Some(from) = dropped.map(|index| *index) {
        if let Some(pointer) = ui.ctx().pointer_interact_pos() {
            let target = grid_drop_target(&cells, pointer);
            if target != from && target != from + 1 {
                let _ = playlist.move_rows(from, 1, target);
            }
        }
    }

    if state.textures.is_pending() {
        // Background previews are being generated: keep frames coming.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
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

    if std::env::var_os("PV_PLAYLIST_PROBE").is_some() {
        // One line per frame: join by `pass` with the PV_PERF_LOG CSV.
        eprintln!(
            "PLAYLIST pass={} us={} width={:.1} cols={} rows={} visible={} down={} grid_us={} texture_us={} elide_us={} {}",
            ui.ctx().cumulative_pass_nr(),
            probe_started.elapsed().as_micros(),
            grid_width,
            columns,
            rows,
            visible.len(),
            ui.input(|input| input.pointer.any_down()),
            grid_us,
            texture_us,
            elide_us,
            state.textures.probe_stats(),
        );
    }

    requests
}

#[cfg(test)]
#[path = "../../tests/ui/playlist_panel.rs"]
mod tests;
