//! Grid geometry and one-cell drawing of the playlist dock.

use std::time::{Duration, Instant};

use crate::playlist::{Playlist, SortMode};
use crate::storyboard::preview::HoveredItem;

use super::captions::CaptionStyle;
use super::PlaylistPanelState;

/// Grid metrics: cells have a fixed width (Ctrl+wheel zooms it), previews keep
/// 16:9 and the caption sits below. Resizing the dock only changes how many
/// columns fit - images are never rescaled.
pub(super) const DEFAULT_CELL_WIDTH: f32 = 112.0;
pub(super) const MIN_CELL_WIDTH: f32 = 64.0;
pub(super) const MAX_CELL_WIDTH: f32 = 320.0;
/// One Ctrl+wheel notch.
pub(super) const CELL_ZOOM_STEP: f32 = 16.0;
/// Save the zoomed width once the wheel has been idle this long.
pub(super) const PREVIEW_PERSIST_DELAY: Duration = Duration::from_millis(500);
pub(super) const CELL_SPACING: f32 = 6.0;
pub(super) const CAPTION_HEIGHT: f32 = 18.0;
pub(super) const IMAGE_ASPECT: f32 = 16.0 / 9.0;
/// Preview textures kept on the GPU (VRAM is the limit, not data).
pub(super) const PREVIEW_TEXTURES: usize = 64;

impl PlaylistPanelState {
    /// Cached filmstrip overlay texture for a thumbnail of `size` (physical
    /// pixels key, so a resize or a HiDPI change just makes a new one).
    pub(super) fn filmstrip_texture(
        &mut self,
        ctx: &egui::Context,
        size: egui::Vec2,
    ) -> egui::TextureHandle {
        let pixels_per_point = ctx.pixels_per_point();
        let key = (
            (size.x * pixels_per_point).round().max(1.0) as u32,
            (size.y * pixels_per_point).round().max(1.0) as u32,
        );
        if self.filmstrip_textures.len() > 8 {
            // Cell sizes change together; a few entries are plenty.
            self.filmstrip_textures.clear();
        }
        self.filmstrip_textures
            .entry(key)
            .or_insert_with(|| {
                ctx.load_texture(
                    format!("playlist-filmstrip-{}x{}", key.0, key.1),
                    filmstrip_image(size, pixels_per_point),
                    egui::TextureOptions::LINEAR,
                )
            })
            .clone()
    }

    /// Restore the persisted preview width at startup.
    pub fn with_preview_width(width: Option<f32>) -> Self {
        Self {
            preview_width: clamp_cell_width(width.unwrap_or(DEFAULT_CELL_WIDTH)),
            ..Self::default()
        }
    }

    /// Ctrl+wheel over the grid: one step per notch, clamped.
    pub(super) fn zoom_previews(&mut self, notches: i32, now: Instant) {
        let width = clamp_cell_width(self.preview_width + notches as f32 * CELL_ZOOM_STEP);
        if width != self.preview_width {
            self.preview_width = width;
            self.preview_changed_at = Some(now);
        }
    }

    /// The width to persist once the wheel has been idle long enough (taken
    /// once, so the app saves it exactly one time).
    pub fn settled_preview_width(&mut self, now: Instant) -> Option<f32> {
        let changed_at = self.preview_changed_at?;
        if now.duration_since(changed_at) < PREVIEW_PERSIST_DELAY {
            return None;
        }
        self.preview_changed_at = None;
        Some(self.preview_width)
    }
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
            filmstrip: false,
            filmstrip_textures: std::collections::HashMap::new(),
        }
    }
}

pub(super) fn matches_filter(playlist: &Playlist, index: usize, filter: &str) -> bool {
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
pub(super) fn grid_columns(width: f32, cell_width: f32) -> usize {
    (((width + CELL_SPACING) / (cell_width + CELL_SPACING)).floor() as usize).max(1)
}

/// Preview height of a cell (the caption is added below it).
pub(super) fn image_height(cell_width: f32) -> f32 {
    (cell_width / IMAGE_ASPECT).max(24.0)
}

/// Full cell height: preview + caption.
pub(super) fn cell_height(cell_width: f32) -> f32 {
    image_height(cell_width) + CAPTION_HEIGHT
}

/// Preview textures to keep for a grid of `columns` x viewport rows, plus a
/// margin for the cells scrolling in next. Never below the default.
pub(super) fn preview_capacity(columns: usize, viewport_height: f32, cell_height: f32) -> usize {
    let rows = (viewport_height / cell_height.max(1.0)).ceil() as usize + 1;
    (rows * columns.max(1) + 16).max(PREVIEW_TEXTURES)
}

/// Insertion index for a drag over the visible grid: before/after the cell
/// under the pointer depending on its half, else after the last visible one.
/// Virtualization means below the grid the target is after the last cell, not
/// the playlist length.
pub(super) fn grid_drop_target(cells: &[(usize, egui::Rect)], pointer: egui::Pos2) -> usize {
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

/// Rect of the per-item remove button: top-right corner, 4 px from the
/// item edges. It may overlap the preview image.
pub(super) fn remove_button_rect(item: egui::Rect, size: f32) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(item.right() - 4.0 - size, item.top() + 4.0),
        egui::vec2(size, size),
    )
}

/// What one grid cell did this frame.
pub(super) struct CellOutcome {
    pub(super) rect: egui::Rect,
    pub(super) play: Option<usize>,
    pub(super) remove: Option<usize>,
    pub(super) hovered: Option<HoveredItem>,
    pub(super) texture_us: u128,
    pub(super) elide_us: u128,
}

/// Standard 35 mm film perforation geometry scaled to a thumbnail width
/// (reference: `.agent-data/references/film-perforations-sprocket-holes-standard.png`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct FilmGeometry {
    /// Film edge to the outer edge of the hole (the dark strip).
    pub(super) strip: f32,
    pub(super) hole: egui::Vec2,
    /// Vertical distance between two holes.
    pub(super) pitch: f32,
}

/// Perforation geometry for a thumbnail of `width` px standing for 35 mm of
/// film: 2.794 x 1.854 mm holes, 4.7498 mm pitch, 2 mm from the edge (the
/// reference drawing's 1.109" is hole center to hole center).
pub(super) fn film_geometry(width: f32) -> Option<FilmGeometry> {
    // Two thirds of the physical scale: at the exact 35 mm mapping the strip
    // dominates the thumbnail. Every proportion stays standard.
    let scale = width / 35.0 * (2.0 / 3.0);
    let geometry = FilmGeometry {
        strip: 4.794 * scale,
        hole: egui::vec2(2.794 * scale, 1.854 * scale),
        pitch: 4.7498 * scale,
    };
    // Below a couple of pixels the drawing reads as noise.
    (geometry.hole.y >= 2.0).then_some(geometry)
}

/// Vertical offsets of the holes in a strip of `height`: centered as a block
/// and never touching the top or bottom edge.
pub(super) fn hole_offsets(height: f32, hole_height: f32, pitch: f32) -> Vec<f32> {
    if height < hole_height || pitch <= 0.0 {
        return Vec::new();
    }
    let count = (((height - hole_height) / pitch).floor() as usize) + 1;
    let used = hole_height + (count - 1) as f32 * pitch;
    let start = (height - used) / 2.0;
    (0..count)
        .map(|index| start + index as f32 * pitch)
        .collect()
}

/// Filmstrip overlay texture for a thumbnail of `size`: the standard
/// perforations rasterized once, then drawn as one quad per cell.
fn filmstrip_image(size: egui::Vec2, pixels_per_point: f32) -> egui::ColorImage {
    let width = ((size.x * pixels_per_point).round() as usize).max(1);
    let height = ((size.y * pixels_per_point).round() as usize).max(1);
    let mut image = egui::ColorImage::filled([width, height], egui::Color32::TRANSPARENT);
    let Some(geometry) = film_geometry(size.x) else {
        return image;
    };
    let strip = geometry.strip * pixels_per_point;
    let hole = geometry.hole * pixels_per_point;
    let radius = hole.y * 0.2;
    let offsets = hole_offsets(size.y, geometry.hole.y, geometry.pitch);
    let base = egui::Color32::from_black_alpha(140);
    let hole_color = egui::Color32::from_white_alpha(210);
    for left in [true, false] {
        let strip_x = if left { 0.0 } else { width as f32 - strip };
        fill_rounded(
            &mut image,
            egui::Rect::from_min_size(
                egui::pos2(strip_x, 0.0),
                egui::vec2(strip, height as f32),
            ),
            0.0,
            base,
        );
        let hole_x = strip_x + (strip - hole.x) / 2.0;
        for offset in &offsets {
            fill_rounded(
                &mut image,
                egui::Rect::from_min_size(
                    egui::pos2(hole_x, offset * pixels_per_point),
                    hole,
                ),
                radius,
                hole_color,
            );
        }
    }
    image
}

/// Fill a rounded rectangle (pixel coordinates) into the image.
fn fill_rounded(
    image: &mut egui::ColorImage,
    rect: egui::Rect,
    radius: f32,
    color: egui::Color32,
) {
    let width = image.size[0];
    let height = image.size[1];
    let radius = radius
        .max(0.0)
        .min(rect.width() / 2.0)
        .min(rect.height() / 2.0);
    let x0 = rect.left().max(0.0) as usize;
    let y0 = rect.top().max(0.0) as usize;
    let x1 = (rect.right().ceil() as usize).min(width);
    let y1 = (rect.bottom().ceil() as usize).min(height);
    for y in y0..y1 {
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            if px < rect.left() || px > rect.right() || py < rect.top() || py > rect.bottom() {
                continue;
            }
            let qx = px.clamp(rect.left() + radius, rect.right() - radius);
            let qy = py.clamp(rect.top() + radius, rect.bottom() - radius);
            let (dx, dy) = (px - qx, py - qy);
            if dx * dx + dy * dy <= radius * radius {
                image.pixels[y * width + x] = color;
            }
        }
    }
}

/// Geometry and timing of one grid cell.
pub(super) struct CellLayout {
    pub(super) index: usize,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) caption_deadline: Instant,
    pub(super) overlay_opacity: f32,
    pub(super) current: Option<usize>,
}

/// Draw one playlist cell (preview, hover animation, caption, remove button
/// and context menu). `None` when the item vanished from the playlist.
pub(super) fn draw_cell(
    ui: &mut egui::Ui,
    playlist: &Playlist,
    state: &mut PlaylistPanelState,
    layout: CellLayout,
) -> Option<CellOutcome> {
    let CellLayout {
        index,
        width: cell_width,
        height,
        caption_deadline,
        overlay_opacity,
        current,
    } = layout;
    let item = playlist.item_at(index)?;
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
    let mut has_image = false;
    let texture_started = Instant::now();
    let texture = state
        .textures
        .texture(ui.ctx(), std::path::Path::new(&item.path));
    let texture_us = texture_started.elapsed().as_micros();
    match texture {
        Some(texture) => {
            let fitted = crate::ui::video_surface::fit_contain(
                image_rect.shrink(2.0),
                texture.size_vec2(),
            );
            has_image = true;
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
            has_image = true;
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
    // Decorative film perforations on top of whichever preview is shown.
    // Always the cell's image area: the fitted rect of the static preview and
    // of the hover slideshow can differ by a pixel, which made the strip jump.
    if state.filmstrip && has_image {
        let overlay_rect = image_rect.shrink(2.0);
        let texture = state.filmstrip_texture(ui.ctx(), overlay_rect.size());
        ui.painter().image(
            texture.id(),
            overlay_rect,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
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
    let caption_started = Instant::now();
    let key = (item.id, bucket, current == Some(index));
    let caption = state.caption(
        ui.ctx(),
        key,
        &item.title,
        CaptionStyle {
            font: font.clone(),
            color,
            max_width: rect.width() - 4.0,
            deadline: caption_deadline,
        },
    );
    let elide_us = caption_started.elapsed().as_micros();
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
    let mut play = None;
    let mut remove = None;
    let mut hovered = None;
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
    Some(CellOutcome {
        rect,
        play,
        remove,
        hovered,
        texture_us,
        elide_us,
    })
}
