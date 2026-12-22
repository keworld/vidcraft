//! Caption layout cache of the playlist grid: one-row galleys, measured at
//! most once per (item, width bucket, current) and spread over frames.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::PlaylistPanelState;

/// Time budget for new caption layouts per frame. A column change exposes a
/// batch of new cells at once; laying all of them out in one frame was a
/// 20-30 ms spike. A time budget adapts to debug/release, and at least one
/// caption is always laid out so progress never stops.
pub(super) const CAPTION_BUDGET: Duration = Duration::from_millis(2);

/// Laid-out captions kept before the cache is dropped.
const CAPTION_CACHE_LIMIT: usize = 2048;

/// How one caption row is laid out.
#[derive(Clone)]
pub(super) struct CaptionStyle {
    pub(super) font: egui::FontId,
    pub(super) color: egui::Color32,
    pub(super) max_width: f32,
    pub(super) deadline: Instant,
}

impl PlaylistPanelState {
    /// Drop the caption cache if it piled up.
    pub(super) fn trim_captions(&mut self) {
        if self.captions.len() > CAPTION_CACHE_LIMIT {
            self.captions.clear();
        }
    }

    /// Cached one-row caption for `key`, laid out only while before
    /// `deadline`; over budget it asks for the next frame instead.
    pub(super) fn caption(
        &mut self,
        ctx: &egui::Context,
        key: (u64, u32, bool),
        text: &str,
        style: CaptionStyle,
    ) -> Option<Arc<egui::Galley>> {
        let CaptionStyle {
            font,
            color,
            max_width,
            deadline,
        } = style;
        if let Some(cached) = self.captions.get(&key) {
            return Some(cached.clone());
        }
        if Instant::now() >= deadline {
            // Over budget: draw it next frame.
            ctx.request_repaint();
            return None;
        }
        let galley = caption_galley(ctx, text, font, color, max_width);
        self.captions.insert(key, galley.clone());
        Some(galley)
    }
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
) -> Arc<egui::Galley> {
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
