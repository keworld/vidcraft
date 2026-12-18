//! Playlist dock (port of `PlaylistView`): preview grid with filter, sort
//! menu, repeat cycle, add/remove/clear/save/load and drag reorder.
//!
//! The panel owns view state and mutates the model directly; requests that
//! need the app (playback, file dialogs, persistence) are returned.

use egui;

use crate::playlist::order::{PlaybackOrder, RepeatMode};
use crate::playlist::{Playlist, SortMode};

/// Grid metrics: cells are at least this wide, previews keep 16:9 and the
/// caption sits below. Resizing the dock only changes how many cells fit and
/// how large they are.
const MIN_CELL_WIDTH: f32 = 96.0;
const CELL_SPACING: f32 = 6.0;
const CAPTION_HEIGHT: f32 = 18.0;
const IMAGE_ASPECT: f32 = 16.0 / 9.0;
/// Preview textures kept on the GPU (VRAM is the limit, not data).
const PREVIEW_TEXTURES: usize = 64;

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
    /// Preview textures of the grid (bounded LRU).
    textures: crate::ui::file_preview::ThumbnailCache,
    /// Filtered indices, valid for the stored (filter, playlist revision).
    visible_cache: Option<(String, u64, std::rc::Rc<Vec<usize>>)>,
    /// Elided captions by (item id, width bucket): resizing re-measures only
    /// when the bucket changes.
    captions: std::collections::HashMap<(u64, u32), String>,
}

impl Default for PlaylistPanelState {
    fn default() -> Self {
        Self {
            filter: String::new(),
            selected: None,
            sort_mode: SortMode::Name,
            sort_ascending: true,
            collapsed: false,
            textures: crate::ui::file_preview::ThumbnailCache::new(PREVIEW_TEXTURES),
            visible_cache: None,
            captions: std::collections::HashMap::new(),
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

/// Columns that fit in `width` (at least one).
fn grid_columns(width: f32) -> usize {
    (((width + CELL_SPACING) / (MIN_CELL_WIDTH + CELL_SPACING)).floor() as usize).max(1)
}

/// One cell's width: the available width split evenly between columns.
fn cell_width(width: f32, columns: usize) -> f32 {
    let columns = columns.max(1);
    ((width - CELL_SPACING * (columns - 1) as f32) / columns as f32).max(1.0)
}

/// Preview height of a cell (the caption is added below it).
fn image_height(cell_width: f32) -> f32 {
    (cell_width / IMAGE_ASPECT).max(24.0)
}

/// Full cell height: preview + caption.
fn cell_height(cell_width: f32) -> f32 {
    image_height(cell_width) + CAPTION_HEIGHT
}

/// Preview textures to keep for a grid of `columns` x viewport rows, plus a
/// margin for the cells scrolling in next. Never below the default.
fn preview_capacity(columns: usize, viewport_height: f32, cell_height: f32) -> usize {
    let rows = (viewport_height / cell_height.max(1.0)).ceil() as usize + 1;
    (rows * columns.max(1) + 16).max(PREVIEW_TEXTURES)
}

/// Insertion index for a drag over the visible grid: before/after the cell
/// under the pointer depending on its half, else after the last visible one.
/// Virtualization means below the grid the target is after the last cell, not
/// the playlist length.
fn grid_drop_target(cells: &[(usize, egui::Rect)], pointer: egui::Pos2) -> usize {
    for (index, rect) in cells {
        if rect.contains(pointer) {
            return if pointer.x < rect.center().x {
                *index
            } else {
                index + 1
            };
        }
    }
    cells.last().map_or(0, |(index, _)| index + 1)
}

/// Shorten `text` with an ellipsis so it fits `max_width` in `font`.
fn elide(ui: &egui::Ui, text: &str, font: &egui::FontId, max_width: f32) -> String {
    let width = |candidate: &str| {
        ui.ctx().fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(candidate.to_owned(), font.clone(), egui::Color32::WHITE)
                .size()
                .x
        })
    };
    if width(text) <= max_width {
        return text.to_string();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let candidate = format!("{}…", chars.iter().collect::<String>());
        if width(&candidate) <= max_width {
            return candidate;
        }
    }
    "…".to_string()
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
    if state.captions.len() > 2048 {
        state.captions.clear();
    }
    let mut cells: Vec<(usize, egui::Rect)> = Vec::new();
    let mut play: Option<usize> = None;
    let mut remove: Option<usize> = None;

    // Reserve the footer row so the list never grows past the panel (an
    // overflowing panel would push its separator into the control panel).
    let footer_height = 32.0;
    let list_height = (ui.available_height() - footer_height).max(40.0);
    // Columns and cell size follow the width: resizing re-arranges the grid
    // and scales the previews. The small reserve is for the scrollbar.
    let grid_width = (ui.available_width() - 10.0).max(1.0);
    let columns = grid_columns(grid_width);
    let width = cell_width(grid_width, columns);
    let height = cell_height(width);
    // Keep every visible cell's texture: with a fixed 64, enlarging the dock
    // evicted cells still on screen and they blinked while being re-decoded.
    state
        .textures
        .reserve(preview_capacity(columns, list_height, height));
    let rows = visible.len().div_ceil(columns);
    let (_, dropped) = ui
        .allocate_ui(egui::Vec2::new(ui.available_width(), list_height), |ui| {
            ui.dnd_drop_zone::<usize, _>(egui::Frame::NONE, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show_rows(ui, height, rows, |ui, row_range| {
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
                                    let Some(item) = playlist.item_at(index) else {
                                        continue;
                                    };
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(width, height),
                                        egui::Sense::hover(),
                                    );
                                    let id = egui::Id::new(("playlist-item", item.id));
                                    // Click-and-drag: a click selects, a double
                                    // click plays and a drag reorders.
                                    let response =
                                        ui.interact(rect, id, egui::Sense::click_and_drag());
                                    response.dnd_set_drag_payload(index);
                                    if response.hovered() {
                                        ui.painter().rect_filled(
                                            rect,
                                            3.0,
                                            ui.visuals().widgets.hovered.weak_bg_fill,
                                        );
                                    }
                                    if state.selected == Some(index) {
                                        ui.painter().rect_filled(
                                            rect,
                                            3.0,
                                            ui.visuals().selection.bg_fill.gamma_multiply(0.35),
                                        );
                                    }
                                    let image_rect = egui::Rect::from_min_size(
                                        rect.min,
                                        egui::vec2(rect.width(), image_height(width)),
                                    );
                                    match state.textures.texture(
                                        ui.ctx(),
                                        std::path::Path::new(&item.path),
                                    ) {
                                        Some(texture) => {
                                            let fitted = crate::ui::video_surface::fit_contain(
                                                image_rect.shrink(2.0),
                                                texture.size_vec2(),
                                            );
                                            ui.painter().image(
                                                texture.id(),
                                                fitted,
                                                egui::Rect::from_min_max(
                                                    egui::Pos2::ZERO,
                                                    egui::pos2(1.0, 1.0),
                                                ),
                                                egui::Color32::WHITE,
                                            );
                                        }
                                        None => {
                                            let placeholder = image_rect.shrink(2.0);
                                            ui.painter().rect_filled(
                                                placeholder,
                                                3.0,
                                                ui.visuals().extreme_bg_color,
                                            );
                                            let center = placeholder.center();
                                            let size =
                                                (placeholder.height() * 0.12).clamp(3.0, 8.0);
                                            ui.painter().add(
                                                egui::Shape::convex_polygon(
                                                    vec![
                                                        center + egui::vec2(-size, -size),
                                                        center + egui::vec2(-size, size),
                                                        center + egui::vec2(size, 0.0),
                                                    ],
                                                    ui.visuals().weak_text_color(),
                                                    egui::Stroke::NONE,
                                                ),
                                            );
                                        }
                                    }
                                    let color = if current == Some(index) {
                                        ui.visuals().selection.bg_fill
                                    } else {
                                        ui.visuals().text_color()
                                    };
                                    let font = if current == Some(index) {
                                        crate::fonts::semibold(11.0)
                                    } else {
                                        egui::FontId::proportional(11.0)
                                    };
                                    // 16 px buckets: a resize drag re-measures
                                    // four times less often than at 4 px.
                                    let bucket = (rect.width() / 16.0) as u32;
                                    let caption = state
                                        .captions
                                        .entry((item.id, bucket))
                                        .or_insert_with(|| {
                                            elide(ui, &item.title, &font, rect.width() - 4.0)
                                        })
                                        .clone();
                                    ui.painter().text(
                                        egui::pos2(rect.center().x, image_rect.bottom() + 2.0),
                                        egui::Align2::CENTER_TOP,
                                        caption,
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
                                    cells.push((index, rect));
                                }
                            });
                        }
                    });
            })
        })
        .inner;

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
    fn grid_columns_and_cell_size_follow_the_width() {
        // Narrow: one column; wide: as many as fit.
        assert_eq!(grid_columns(50.0), 1);
        assert_eq!(grid_columns(200.0), 2);
        let wide = 1000.0;
        let columns = grid_columns(wide);
        let cell = cell_width(wide, columns);
        assert!(columns >= 9, "columns = {columns}");
        // The row fills the width exactly.
        assert!(
            (columns as f32 * (cell + CELL_SPACING) - CELL_SPACING - wide).abs() < 0.01
        );
        // Wider cells mean taller previews (scaled), a fixed caption.
        let narrow = cell_height(cell_width(200.0, grid_columns(200.0)));
        let broad = cell_height(cell);
        assert!(broad > narrow);
        assert!((broad - image_height(cell) - CAPTION_HEIGHT).abs() < 1e-4);
    }

    #[test]
    fn preview_capacity_covers_the_whole_visible_grid() {
        // A small dock stays at the default budget.
        assert_eq!(preview_capacity(2, 400.0, 84.0), 64);
        // A wide dock needs more than the old fixed 64.
        let wide = preview_capacity(9, 1000.0, 54.0);
        assert!(wide > 64, "wide = {wide}");
        assert!(preview_capacity(9, 2000.0, 54.0) > wide);
        assert!(wide >= 9 * (1000.0f32 / 54.0).ceil() as usize);
    }

    #[test]
    fn grid_drop_target_uses_cell_halves() {
        let cell = |index: usize, x: f32, y: f32| {
            (
                index,
                egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(100.0, 60.0)),
            )
        };
        let cells = vec![cell(10, 0.0, 0.0), cell(11, 106.0, 0.0), cell(12, 0.0, 66.0)];
        // Left half inserts before the cell, right half after it.
        assert_eq!(grid_drop_target(&cells, egui::pos2(10.0, 30.0)), 10);
        assert_eq!(grid_drop_target(&cells, egui::pos2(90.0, 30.0)), 11);
        assert_eq!(grid_drop_target(&cells, egui::pos2(180.0, 30.0)), 12);
        // Outside the visible grid: after the last visible cell.
        assert_eq!(grid_drop_target(&cells, egui::pos2(500.0, 500.0)), 13);
        assert_eq!(grid_drop_target(&[], egui::pos2(1.0, 1.0)), 0);
    }

    /// Performance probe: width sweep like dragging the dock edge.
    /// Run: cargo test playlist_resize_benchmark -- --ignored --nocapture
    #[test]
    #[ignore = "performance benchmark"]
    fn playlist_resize_benchmark() {
        use std::time::Instant;
        let mut playlist = Playlist::new();
        for index in 0..2000 {
            let _ = playlist.append_item(&format!("/tmp/clip{index}.mp4"), "", None);
        }
        let mut order = PlaybackOrder::new(1);
        let mut state = PlaylistPanelState::default();
        let ctx = egui::Context::default();
        let mut times = Vec::new();
        for width in (200..=900).step_by(5) {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 900.0),
                )),
                ..Default::default()
            };
            let start = Instant::now();
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(width as f32);
                ui.set_height(700.0);
                let _ = playlist_panel(ui, &mut playlist, &mut order, &mut state);
            });
            output.textures_delta.clear();
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        let mut sorted = times;
        sorted.sort_by(|a, b| a.total_cmp(b));
        println!(
            "playlist resize sweep (2000 items, 200..900 px): p50={:.2} ms p95={:.2} ms max={:.2} ms",
            crate::perf::percentile(&sorted, 0.5),
            crate::perf::percentile(&sorted, 0.95),
            sorted.last().copied().unwrap_or(0.0)
        );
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
