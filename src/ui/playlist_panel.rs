//! Playlist dock (port of `PlaylistView`): preview grid with filter, sort
//! menu, repeat cycle, add/remove/clear/save/load and drag reorder.
//!
//! The panel owns view state and mutates the model directly; requests that
//! need the app (playback, file dialogs, persistence) are returned.

use egui;

use crate::playlist::order::{PlaybackOrder, RepeatMode};
use crate::playlist::{Playlist, SortMode};
use crate::storyboard::preview::{HoverImage, HoveredItem};

/// Grid metrics: cells have a fixed width (Ctrl+wheel zooms it), previews keep
/// 16:9 and the caption sits below. Resizing the dock only changes how many
/// columns fit - images are never rescaled.
const DEFAULT_CELL_WIDTH: f32 = 112.0;
const MIN_CELL_WIDTH: f32 = 64.0;
const MAX_CELL_WIDTH: f32 = 320.0;
/// One Ctrl+wheel notch.
const CELL_ZOOM_STEP: f32 = 16.0;
/// Save the zoomed width once the wheel has been idle this long.
const PREVIEW_PERSIST_DELAY: std::time::Duration = std::time::Duration::from_millis(500);
const CELL_SPACING: f32 = 6.0;
const CAPTION_HEIGHT: f32 = 18.0;
const IMAGE_ASPECT: f32 = 16.0 / 9.0;
/// Preview textures kept on the GPU (VRAM is the limit, not data).
const PREVIEW_TEXTURES: usize = 64;
/// Time budget for new caption layouts per frame. A column change exposes a
/// batch of new cells at once; laying all of them out in one frame was a
/// 20-30 ms spike. A time budget adapts to debug/release, and at least one
/// caption is always laid out so progress never stops.
const CAPTION_BUDGET: std::time::Duration = std::time::Duration::from_millis(2);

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
    /// Keyframe animation to draw over one item (set by the app).
    pub hover_image: Option<HoverImage>,
}

impl Default for PlaylistPanelState {
    fn default() -> Self {
        Self {
            filter: String::new(),
            selected: None,
            sort_mode: SortMode::Name,
            sort_ascending: true,
            collapsed: false,
            min_width: 200.0,
            preview_width: DEFAULT_CELL_WIDTH,
            preview_changed_at: None,
            textures: crate::ui::file_preview::ThumbnailCache::new(PREVIEW_TEXTURES),
            visible_cache: None,
            captions: std::collections::HashMap::new(),
            hovered: None,
            hover_image: None,
        }
    }
}

impl PlaylistPanelState {
    /// Restore the persisted preview width at startup.
    pub fn with_preview_width(width: Option<f32>) -> Self {
        Self {
            preview_width: clamp_cell_width(width.unwrap_or(DEFAULT_CELL_WIDTH)),
            ..Self::default()
        }
    }

    /// Ctrl+wheel over the grid: one step per notch, clamped.
    fn zoom_previews(&mut self, notches: i32, now: std::time::Instant) {
        let width = clamp_cell_width(self.preview_width + notches as f32 * CELL_ZOOM_STEP);
        if width != self.preview_width {
            self.preview_width = width;
            self.preview_changed_at = Some(now);
        }
    }

    /// The width to persist once the wheel has been idle long enough (taken
    /// once, so the app saves it exactly one time).
    pub fn settled_preview_width(&mut self, now: std::time::Instant) -> Option<f32> {
        let changed_at = self.preview_changed_at?;
        if now.duration_since(changed_at) < PREVIEW_PERSIST_DELAY {
            return None;
        }
        self.preview_changed_at = None;
        Some(self.preview_width)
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

/// Cell width bounds (Ctrl+wheel zoom and the persisted setting).
fn clamp_cell_width(width: f32) -> f32 {
    if width.is_finite() {
        width.clamp(MIN_CELL_WIDTH, MAX_CELL_WIDTH)
    } else {
        DEFAULT_CELL_WIDTH
    }
}

/// Columns of fixed-width cells that fit in `width` (at least one). The only
/// thing a dock resize changes.
fn grid_columns(width: f32, cell_width: f32) -> usize {
    (((width + CELL_SPACING) / (cell_width + CELL_SPACING)).floor() as usize).max(1)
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

/// One-row caption, truncated with an ellipsis by egui itself: a single
/// layout per caption (cached by the caller) instead of re-measuring every
/// prefix.
fn caption_galley(
    ctx: &egui::Context,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    job.wrap.max_width = max_width;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ctx.fonts_mut(|fonts| fonts.layout_job(job))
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
    if state.captions.len() > 2048 {
        state.captions.clear();
    }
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
    if ui
        .ctx()
        .pointer_hover_pos()
        .is_some_and(|pos| list_rect.contains(pos))
        && ui.input(|input| input.modifiers.ctrl)
    {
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
    // Probe sub-timers: where a resize frame spends its time.
    let mut texture_us = 0u128;
    let mut elide_us = 0u128;
    let grid_started = std::time::Instant::now();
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
                                        egui::vec2(cell_width, height),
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
                                        egui::vec2(rect.width(), image_height(cell_width)),
                                    );
                                    let texture_started = std::time::Instant::now();
                                    let texture = state.textures.texture(
                                        ui.ctx(),
                                        std::path::Path::new(&item.path),
                                    );
                                    texture_us += texture_started.elapsed().as_micros();
                                    match texture {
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
                                    // Hover animation (keyframe slideshow) drawn
                                    // over the static preview of this item.
                                    if let Some(image) = &state.hover_image {
                                        if image.index == index {
                                            let fitted = crate::ui::video_surface::fit_contain(
                                                image_rect.shrink(2.0),
                                                image.texture.size_vec2(),
                                            );
                                            ui.painter().image(
                                                image.texture.id(),
                                                fitted,
                                                egui::Rect::from_min_max(
                                                    egui::Pos2::ZERO,
                                                    egui::pos2(1.0, 1.0),
                                                ),
                                                egui::Color32::WHITE,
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
                                    let caption_started = std::time::Instant::now();
                                    let key = (item.id, bucket, current == Some(index));
                                    let caption = match state.captions.get(&key) {
                                        Some(cached) => Some(cached.clone()),
                                        None if std::time::Instant::now() < caption_deadline => {
                                            Some(
                                                state
                                                    .captions
                                                    .entry(key)
                                                    .or_insert_with(|| {
                                                        caption_galley(
                                                            ui.ctx(),
                                                            &item.title,
                                                            font.clone(),
                                                            color,
                                                            rect.width() - 4.0,
                                                        )
                                                    })
                                                    .clone(),
                                            )
                                        }
                                        None => {
                                            // Over budget: draw it next frame.
                                            ui.ctx().request_repaint();
                                            None
                                        }
                                    };
                                    elide_us += caption_started.elapsed().as_micros();
                                    if let Some(caption) = caption {
                                        ui.painter().galley(
                                            egui::pos2(
                                                rect.center().x - caption.size().x / 2.0,
                                                image_rect.bottom() + 2.0,
                                            ),
                                            caption,
                                            color,
                                        );
                                    }
                                    // Remove button: top-right, 4 px inset,
                                    // painted over the preview. Circular
                                    // background with the overlay panel alpha;
                                    // hover turns it red like the title-bar x.
                                    let remove_size = 18.0;
                                    let remove_rect = remove_button_rect(rect, remove_size);
                                    let remove_response = ui.interact(
                                        remove_rect,
                                        egui::Id::new(("playlist-remove", item.id)),
                                        egui::Sense::click(),
                                    );
                                    let remove_hovered = remove_response.hovered()
                                        || remove_response.has_focus();
                                    let danger = ui.visuals().error_fg_color;
                                    let background = if remove_hovered {
                                        danger.gamma_multiply(0.25)
                                    } else {
                                        let [r, g, b, _] =
                                            ui.visuals().panel_fill.to_srgba_unmultiplied();
                                        egui::Color32::from_rgba_unmultiplied(
                                            r,
                                            g,
                                            b,
                                            (overlay_opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
                                        )
                                    };
                                    ui.painter().circle_filled(
                                        remove_rect.center(),
                                        remove_size / 2.0,
                                        background,
                                    );
                                    let icon_color = if remove_hovered {
                                        danger
                                    } else {
                                        ui.visuals().text_color()
                                    };
                                    crate::ui::icons::draw_icon(
                                        ui,
                                        "x",
                                        remove_rect.shrink(4.5),
                                        icon_color,
                                    );
                                    if remove_response
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .on_hover_text("Remove from playlist")
                                        .clicked()
                                    {
                                        remove = Some(index);
                                    }
                                    if response.hovered()
                                        && !remove_hovered
                                        && !response.dragged()
                                    {
                                        hovered = Some(HoveredItem {
                                            index,
                                            path: item.path.clone(),
                                        });
                                    }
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
    state.hovered = hovered;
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

/// Rect of the per-item remove button: top-right corner, 4 px from the
/// item edges. It may overlap the preview image.
fn remove_button_rect(item: egui::Rect, size: f32) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(item.right() - 4.0 - size, item.top() + 4.0),
        egui::vec2(size, size),
    )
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
    fn remove_button_sits_in_the_top_right_corner_with_a_4px_margin() {
        let item = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(120.0, 90.0));
        let button = remove_button_rect(item, 18.0);
        assert_eq!(button.size(), egui::vec2(18.0, 18.0));
        assert!((item.right() - button.right() - 4.0).abs() < f32::EPSILON);
        assert!((button.top() - item.top() - 4.0).abs() < f32::EPSILON);
        // Overlaps the preview area (the image starts at the item top).
        assert!(button.intersects(item));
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
            requests = playlist_panel(ui, &mut playlist, &mut order, &mut state, 0.85);
        });
        output.textures_delta.clear();
        assert!(requests.is_empty());

        // The collapsed strip is drawn by the app as a floating toggle, not
        // by this panel; the panel itself only runs expanded.
    }

    #[test]
    fn the_minimum_width_fits_the_action_row_on_one_line() {
        let ctx = egui::Context::default();
        let mut playlist = Playlist::new();
        playlist.append_item("/media/a.mp4", "", None);
        let mut order = PlaybackOrder::new(1);
        let mut state = PlaylistPanelState::default();
        let mut run = |state: &mut PlaylistPanelState, width: f32| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(width);
                ui.set_height(600.0);
                let _ = playlist_panel(ui, &mut playlist, &mut order, state, 0.85);
            });
            output.textures_delta.clear();
        };
        run(&mut state, 900.0);
        let min = state.min_width;
        assert!(min > 100.0, "min = {min}");
        // At exactly the minimum the row still fits: the measurement is
        // stable instead of shrinking (a wrap would make it smaller).
        run(&mut state, min);
        assert_eq!(state.min_width, min);
    }

    /// Manual probe: does the measured minimum stay put when squeezed?
    /// Run: cargo test probe_min_width_sweep -- --ignored --nocapture
    #[test]
    #[ignore = "manual probe"]
    fn probe_min_width_sweep() {
        let ctx = egui::Context::default();
        let mut playlist = Playlist::new();
        playlist.append_item("/media/a.mp4", "", None);
        let mut order = PlaybackOrder::new(1);
        let mut state = PlaylistPanelState::default();
        for width in [300.0, 260.0, 240.0, 230.0, 222.0, 216.0, 212.0, 210.0, 206.0, 200.0] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(width);
                ui.set_height(600.0);
                let _ = playlist_panel(ui, &mut playlist, &mut order, &mut state, 0.85);
            });
            output.textures_delta.clear();
            eprintln!("width {width:5.1} -> min_width {:5.1}", state.min_width);
        }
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
    fn resizing_only_changes_the_column_count() {
        // The cell geometry is constant whatever the dock width.
        let width = DEFAULT_CELL_WIDTH;
        assert_eq!(cell_height(width), image_height(width) + CAPTION_HEIGHT);
        assert!((width / image_height(width) - IMAGE_ASPECT).abs() < 1e-4);
        // Only how many fixed cells fit changes.
        assert_eq!(grid_columns(50.0, width), 1);
        // Two 112 px cells plus the spacing need 230 px.
        assert_eq!(grid_columns(229.0, width), 1);
        assert_eq!(grid_columns(230.0, width), 2);
        assert_eq!(grid_columns(1000.0, width), 8);
        assert!(grid_columns(2000.0, width) > grid_columns(1000.0, width));
        // Bigger cells (Ctrl+wheel) mean fewer columns in the same width.
        assert_eq!(grid_columns(1000.0, 2.0 * width), 4);
    }

    #[test]
    fn ctrl_wheel_zooms_the_previews_and_clamps() {
        let now = std::time::Instant::now();
        let mut state = PlaylistPanelState::default();
        assert_eq!(state.preview_width, DEFAULT_CELL_WIDTH);
        state.zoom_previews(1, now);
        assert_eq!(state.preview_width, DEFAULT_CELL_WIDTH + CELL_ZOOM_STEP);
        state.zoom_previews(-3, now);
        assert_eq!(state.preview_width, DEFAULT_CELL_WIDTH - 2.0 * CELL_ZOOM_STEP);
        state.zoom_previews(100, now);
        assert_eq!(state.preview_width, MAX_CELL_WIDTH);
        state.zoom_previews(-100, now);
        assert_eq!(state.preview_width, MIN_CELL_WIDTH);
        // A restored value is clamped too.
        assert_eq!(
            PlaylistPanelState::with_preview_width(Some(9999.0)).preview_width,
            MAX_CELL_WIDTH
        );
        assert_eq!(
            PlaylistPanelState::with_preview_width(None).preview_width,
            DEFAULT_CELL_WIDTH
        );
    }

    #[test]
    fn the_zoomed_width_is_persisted_only_after_the_wheel_stops() {
        let now = std::time::Instant::now();
        let mut state = PlaylistPanelState::default();
        state.zoom_previews(2, now);
        assert_eq!(
            state.settled_preview_width(now + PREVIEW_PERSIST_DELAY / 2),
            None
        );
        assert_eq!(
            state.settled_preview_width(now + PREVIEW_PERSIST_DELAY),
            Some(DEFAULT_CELL_WIDTH + 2.0 * CELL_ZOOM_STEP)
        );
        // Taken once: the app saves it a single time.
        assert_eq!(
            state.settled_preview_width(now + PREVIEW_PERSIST_DELAY),
            None
        );
    }

    #[test]
    fn ctrl_wheel_over_the_grid_resizes_the_cells() {
        let ctx = egui::Context::default();
        let mut playlist = Playlist::new();
        playlist.append_item("/media/a.mp4", "", None);
        let mut order = PlaybackOrder::new(1);
        let mut state = PlaylistPanelState::default();
        let base = state.preview_width;
        let mut run = |state: &mut PlaylistPanelState, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 800.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(400.0);
                ui.set_height(800.0);
                let _ = playlist_panel(ui, &mut playlist, &mut order, state, 0.85);
            });
            output.textures_delta.clear();
        };
        run(
            &mut state,
            vec![egui::Event::PointerMoved(egui::pos2(200.0, 400.0))],
        );
        let ctrl = egui::Modifiers {
            ctrl: true,
            ..Default::default()
        };
        let wheel = |modifiers| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::Vec2::new(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            modifiers,
        };
        // Ctrl+wheel over the grid zooms.
        run(
            &mut state,
            vec![
                egui::Event::ModifiersChanged(ctrl),
                wheel(ctrl),
            ],
        );
        assert!(state.preview_width > base);
        // Plain wheel does not.
        let before = state.preview_width;
        run(
            &mut state,
            vec![
                egui::Event::ModifiersChanged(egui::Modifiers::NONE),
                wheel(egui::Modifiers::NONE),
            ],
        );
        assert_eq!(state.preview_width, before);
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
                let _ = playlist_panel(ui, &mut playlist, &mut order, &mut state, 0.85);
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
                let _ = playlist_panel(ui, &mut playlist, &mut order, &mut state, 0.85);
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
