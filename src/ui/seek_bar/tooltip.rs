//! Floating seek tooltip: time (and chapter) label plus the thumbnail frame.

use egui::{Color32, Pos2, Rect, Stroke, Vec2};

use super::format::{chapter_at, format_time_fixed, ChapterMark};

/// Everything the floating seek tooltip needs for one frame.
pub(crate) struct SeekTooltip<'a> {
    pub(crate) anchor: Pos2,
    pub(crate) time: f64,
    pub(crate) chapters: &'a [ChapterMark],
    pub(crate) thumbnail: Option<&'a egui::TextureHandle>,
    pub(crate) video_rect: Option<egui::Rect>,
    /// Bottom edge of the tooltip.
    pub(crate) bottom: f32,
    pub(crate) accent: Color32,
}

/// Shadow of the thumbnail tooltip, matching Muffin's focused window shadow:
/// `MetaShadowParams { radius: 10, top_fade: -1, x_offset: 0, y_offset: 3,
/// opacity: 128 }` (Muffin 6.8.7, `meta-shadow-factory.c`). egui's `blur` is
/// the penumbra width, the closest equivalent to Muffin's Gaussian radius.
pub fn thumbnail_shadow() -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, 3],
        blur: 10,
        spread: 0,
        color: Color32::from_black_alpha(128),
    }
}

/// Golden-ratio corner radius: a small fraction of the short side
/// (`phi^-6` ≈ 5.6 %) so the rounding stays subtle and balanced at any size,
/// clamped to half the short side.
pub fn golden_radius(size: Vec2) -> f32 {
    let phi = std::f32::consts::GOLDEN_RATIO;
    let short = size.x.min(size.y).max(0.0);
    (short * phi.powi(-6)).clamp(0.0, short / 2.0)
}

/// Tooltip size budget: a 1:5 miniature of the video surface, centered on
/// `anchor_x`, with its bottom edge at `bottom`, kept inside `screen`.
pub fn tooltip_rect(video_rect: Rect, anchor_x: f32, bottom: f32, screen: Rect) -> Rect {
    let size = (video_rect.size() / 5.0).max(egui::vec2(48.0, 27.0));
    let min_x = screen.left() + 4.0;
    let max_x = (screen.right() - size.x - 4.0).max(min_x);
    let x = (anchor_x - size.x / 2.0).clamp(min_x, max_x);
    Rect::from_min_size(Pos2::new(x, bottom - size.y), size)
}

/// Frame of the tooltip thumbnail: as large as the 1:5 surface budget allows,
/// but hugging the image aspect (no black bars), centered on `anchor_x` with
/// its bottom edge at `bottom`, kept inside `screen`.
pub fn tooltip_image_rect(
    video_rect: Rect,
    anchor_x: f32,
    bottom: f32,
    screen: Rect,
    image_size: Vec2,
) -> Rect {
    let budget = tooltip_rect(video_rect, anchor_x, bottom, screen);
    let size = crate::ui::video_surface::fit_contain(
        Rect::from_min_size(Pos2::ZERO, budget.size()),
        image_size,
    )
    .size();
    Rect::from_min_size(
        Pos2::new(budget.center().x - size.x / 2.0, bottom - size.y),
        size,
    )
}

pub(crate) fn show_seek_tooltip(ctx: &egui::Context, tooltip: SeekTooltip<'_>) {
    let SeekTooltip {
        anchor,
        time,
        chapters,
        thumbnail,
        video_rect,
        bottom,
        accent,
    } = tooltip;
    let time_text = format_time_fixed(time);
    let chapter = chapter_at(chapters, time).filter(|chapter| !chapter.title.is_empty());
    let label = match chapter {
        Some(chapter) => format!("{time_text}  {}", chapter.title),
        None => time_text,
    };
    let screen = ctx.content_rect();
    // A layer painter draws immediately in the tooltip layer: no widget, no
    // default tooltip delay.
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::new("seek-bar-tooltip"),
    ));
    let Some(texture) = thumbnail else {
        // No image yet: only the time, never an empty frame (spec 4.4).
        let font = egui::FontId::monospace(12.0);
        let galley = ctx.fonts_mut(|fonts| {
            fonts.layout_no_wrap(label.clone(), font.clone(), Color32::WHITE)
        });
        let size = galley.size() + egui::vec2(12.0, 6.0);
        let min_x = screen.left() + 4.0;
        let max_x = (screen.right() - size.x - 4.0).max(min_x);
        let x = (anchor.x - size.x / 2.0).clamp(min_x, max_x);
        let rect = Rect::from_min_size(Pos2::new(x, bottom - size.y), size);
        painter.rect_filled(rect, 4.0, Color32::from_black_alpha(210));
        painter.galley(rect.min + egui::vec2(6.0, 3.0), galley, Color32::WHITE);
        return;
    };
    // The frame hugs the image: the 1:5 miniature of the video display
    // surface only sets the size budget, so the thumbnail stays proportional
    // to the video area while never showing black bars.
    let surface = video_rect.unwrap_or(screen);
    let rect = tooltip_image_rect(surface, anchor.x, bottom, screen, texture.size_vec2());
    // The image itself is rounded; the radius is a small golden-ratio
    // fraction of its size.
    let radius = golden_radius(rect.size()).round();
    // Drop shadow behind the image, from Muffin's focused window shadow
    // (MetaShadowParams: radius 10, y offset 3, opacity 128), which is the
    // Cinnamon look the user asked for.
    painter.add(thumbnail_shadow().as_shape(rect, egui::CornerRadius::same(radius as u8)));
    painter.add(
        egui::epaint::RectShape::filled(
            rect,
            egui::CornerRadius::same(radius as u8),
            Color32::WHITE,
        )
        .with_texture(
            texture.id(),
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        ),
    );
    // 1 px border in the active theme accent (same as the seek fill).
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, accent),
        egui::StrokeKind::Inside,
    );
    // Time (and chapter) over the image, bottom-left.
    let font = egui::FontId::monospace(12.0);
    let galley = painter.layout_no_wrap(label, font, Color32::WHITE);
    // Time chip centered on the bottom edge of the thumbnail frame.
    let text_pos = Pos2::new(
        rect.center().x - galley.size().x / 2.0,
        rect.bottom() - galley.size().y - 6.0,
    );
    painter.rect_filled(
        Rect::from_min_size(text_pos, galley.size()).expand2(egui::vec2(4.0, 2.0)),
        0.0,
        Color32::from_black_alpha(180),
    );
    painter.galley(text_pos, galley, Color32::WHITE);
}
