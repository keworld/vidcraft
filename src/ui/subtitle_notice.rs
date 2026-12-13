//! Subtitle-styled notification channel. Replaces the removed status bar:
//! transient app messages are drawn over the video like subtitles, above the
//! control panel, with the user's subtitle style.

use egui::{Color32, FontId, Rect};

use crate::notify::NotificationCenter;
use crate::subtitle::{parse_hex_rgb, SubtitlePrefs};

/// Draw the active notifications centered above the control panel.
pub fn draw(
    ui: &egui::Ui,
    center: &NotificationCenter,
    prefs: &SubtitlePrefs,
    video_rect: Rect,
    control_rect: Rect,
) {
    if center.is_hidden() || video_rect.height() <= 0.0 {
        return;
    }
    let messages = center.active();
    if messages.is_empty() {
        return;
    }
    let font_size = (video_rect.height() * prefs.font_size_percent / 100.0).clamp(11.0, 72.0);
    let font = FontId::proportional(font_size);
    let color = parse_hex_rgb(&prefs.text_color)
        .map(|(r, g, b)| Color32::from_rgb(r, g, b))
        .unwrap_or(Color32::WHITE);
    let outline =
        (prefs.outline_px * video_rect.height() / 1080.0).clamp(0.0, 4.0).max(1.0);
    let outline_color = parse_hex_rgb(&prefs.outline_color)
        .map(|(r, g, b)| Color32::from_rgb(r, g, b))
        .unwrap_or(Color32::BLACK);
    let painter = ui.painter().with_clip_rect(video_rect);

    let panel_top = if control_rect == Rect::NOTHING {
        video_rect.bottom()
    } else {
        control_rect.top()
    };
    let margin = video_rect.height() * prefs.bottom_margin_percent / 100.0;
    let mut y = panel_top - margin;

    for message in messages.iter().rev() {
        let galley = painter.layout_no_wrap(message.message.clone(), font.clone(), color);
        let size = galley.size();
        let pos = egui::pos2(video_rect.center().x - size.x / 2.0, y - size.y);
        if prefs.background_opacity > 0 {
            let alpha = (u16::from(prefs.background_opacity) * 255 / 100) as u8;
            painter.rect_filled(
                Rect::from_min_size(pos, size).expand(4.0),
                3.0,
                Color32::from_black_alpha(alpha),
            );
        }
        for (dx, dy) in [
            (-outline, 0.0),
            (outline, 0.0),
            (0.0, -outline),
            (0.0, outline),
            (-outline, -outline),
            (outline, -outline),
            (-outline, outline),
            (outline, outline),
        ] {
            painter.galley(pos + egui::vec2(dx, dy), galley.clone(), outline_color);
        }
        painter.galley(pos, galley.clone(), color);
        y = pos.y - 4.0;
    }
}
