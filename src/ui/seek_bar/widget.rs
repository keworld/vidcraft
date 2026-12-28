//! The spec-compliant seek bar widget: layout and interaction.

use std::time::{Duration, Instant};

use egui::{Color32, Pos2};

use super::format::{format_remaining, format_time_fixed, ChapterMark};
use super::geometry::{
    clamp_seek_target, fraction, percent_target, position_from_fraction, step_target,
    target_from_pointer, AbLoop, TrackGeometry,
};
use super::scrub::SeekBarState;
use super::tooltip::{show_seek_tooltip, SeekTooltip};
use super::track::{paint_seek_track, TrackStyle};

/// Track height at rest (spec SB-01).
pub const TRACK_HEIGHT: f32 = 4.0;
/// Track height while hovered or dragged.
pub const TRACK_HOVER_HEIGHT: f32 = 8.0;
/// Minimum pointer hit area (spec: at least 24 px).
pub const HIT_HEIGHT: f32 = 26.0;
/// Thumb radius at rest and while hovered/dragged.
pub const THUMB_RADIUS: f32 = 6.0;
pub const THUMB_RADIUS_ACTIVE: f32 = 8.0;

/// Configurable thresholds of the seek bar. The app fills them from settings;
/// the defaults match the specification.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeekBarConfig {
    pub wheel_step: f64,
    pub drag_throttle: Duration,
    pub page_step: f64,
    pub track_height: f32,
    pub track_hover_height: f32,
}

impl Default for SeekBarConfig {
    fn default() -> Self {
        Self {
            wheel_step: 5.0,
            drag_throttle: Duration::from_millis(250),
            page_step: 60.0,
            track_height: TRACK_HEIGHT,
            track_hover_height: TRACK_HOVER_HEIGHT,
        }
    }
}

/// Everything the extended widget reads this frame.
pub struct SeekBarInput<'a> {
    pub position: f64,
    pub duration: f64,
    pub ab: Option<AbLoop>,
    pub chapters: &'a [ChapterMark],
    pub config: SeekBarConfig,
    /// Known duration and a seekable file.
    pub enabled: bool,
    /// Why the bar is disabled (shown as a tooltip).
    pub disabled_hint: Option<&'a str>,
    /// Show the remaining time instead of the elapsed time.
    pub show_remaining: bool,
    /// Thumbnail to show in the tooltip, with its time and tolerance.
    pub preview_image: Option<TooltipImage<'a>>,
    /// Rect of the video display surface: the tooltip is a 1:5 miniature of
    /// it (so portrait video keeps its side bars).
    pub video_rect: Option<egui::Rect>,
    /// Bottom edge of the tooltip (10 px above the control panel when known).
    pub tooltip_bottom: Option<f32>,
    pub now: Instant,
}

/// What the user did on the bar this frame.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct SeekBarOutput {
    /// Time under the painted thumb (the overlay/commit preview).
    pub preview: Option<SeekPreview>,
    /// Time under the pointer (the tooltip thumbnail). Equal to `preview`
    /// while dragging; different while wheeling (tooltip = cursor).
    pub cursor_time: Option<f64>,
    /// Exact seek (click, release, wheel settle).
    pub commit: Option<f64>,
    /// Scrub cancelled with Esc: seek back to this position.
    pub cancel_restore: Option<f64>,
    /// The time label was clicked.
    pub toggle_remaining: bool,
    /// A pointer drag just began: the app pauses and remembers the play state.
    pub drag_started: bool,
    /// A wheel scrub just began: same pause bookkeeping as a drag.
    pub wheel_started: bool,
    /// The exact seek comes from releasing a drag.
    pub drag_released: bool,
    /// The exact seek comes from a wheel scrub going idle.
    pub wheel_released: bool,
    /// Id of the track widget (the control panel's focus target).
    pub track_id: Option<egui::Id>,
}

/// A thumbnail the tooltip shows, with the time it represents. `current` says
/// whether it still matches the cursor: a stale image is displayed (no
/// blinking) but a click falls back to the cursor instead of its time.
#[derive(Clone, Copy)]
pub struct TooltipImage<'a> {
    pub time: f64,
    pub current: bool,
    pub texture: &'a egui::TextureHandle,
}

/// The preview position of one frame: the single value consumed by the
/// tooltip, the thumbnail and the seek overlay. Single source of truth for
/// "what time is being previewed".
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeekPreview {
    /// Time under the painted thumb (smoothed while dragging, exact on hover).
    pub time: f64,
}

/// Draw the spec-compliant seek bar plus its time labels. Returns what the
/// user did; the caller owns seeking, throttling and pending targets.
pub fn seek_bar_ui_ex(
    ui: &mut egui::Ui,
    state: &mut SeekBarState,
    input: SeekBarInput<'_>,
) -> SeekBarOutput {
    let mut output = SeekBarOutput::default();
    let duration = if input.duration.is_finite() && input.duration > 0.0 {
        input.duration
    } else {
        0.0
    };
    let known = duration > 0.0;
    let enabled = input.enabled && known;
    let visuals = ui.visuals().clone();

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let font = egui::FontId::monospace(12.0);
        let text_color = visuals.text_color();
        // Reserve the widest label so the track never shifts.
        let label_width = ui
            .painter()
            .layout_no_wrap("-00:00:00".to_owned(), font.clone(), text_color)
            .size()
            .x
            + 2.0;
        let total_text = if known {
            format_time_fixed(duration)
        } else {
            "--:--".to_string()
        };
        let total_width = ui
            .painter()
            .layout_no_wrap(total_text.clone(), font.clone(), text_color)
            .size()
            .x;
        let current_text = if input.show_remaining && known {
            format_remaining(input.position, duration)
        } else {
            format_time_fixed(input.position)
        };

        let label_sense = if known {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        };
        let (current_rect, current_response) =
            ui.allocate_exact_size(egui::vec2(label_width, HIT_HEIGHT), label_sense);
        ui.painter().text(
            current_rect.left_center(),
            egui::Align2::LEFT_CENTER,
            &current_text,
            font.clone(),
            text_color,
        );
        if current_response.clicked() {
            output.toggle_remaining = true;
        }
        if known {
            current_response.on_hover_text("Click to switch elapsed/remaining");
        }

        let track_width =
            (ui.available_width() - total_width - ui.spacing().item_spacing.x).max(1.0);
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(track_width, HIT_HEIGHT),
            if enabled {
                egui::Sense::click_and_drag()
            } else {
                egui::Sense::hover()
            },
        );
        state.track_rect = Some(rect);
        output.track_id = Some(response.id);

        if enabled {
            let pointer = response
                .interact_pointer_pos()
                .or_else(|| ui.input(|i| i.pointer.latest_pos()));
            if response.clicked() {
                if let Some(pos) = pointer {
                    // Commit to what the tooltip showed: an image that is still
                    // current decides the time, the cursor is the fallback.
                    // Ignore static cover art frames (e.g. mp3 attached picture at
                    // t=0) that are far from the actual pointer position.
                    let cursor = target_from_pointer(pos.x, rect, duration);
                    let target = input
                        .preview_image
                        .filter(|image| image.current && (image.time - cursor).abs() <= 30.0)
                        .map(|image| image.time)
                        .unwrap_or(cursor);
                    output.commit = Some(clamp_seek_target(target, duration));
                }
            }
            if response.drag_started() {
                let origin = state.preview().unwrap_or(input.position);
                state.begin(origin);
                output.drag_started = true;
                response.request_focus();
            }
            if response.dragged() && !state.is_dragging() {
                // A press that became a drag without a start frame.
                state.begin(input.position);
            }
            if response.hovered() {
                let notches = crate::ui::wheel::notches(ui, response.id);
                if notches != 0 {
                    let delta = f64::from(notches) * input.config.wheel_step;
                    let started = !state.is_scrubbing();
                    if state.wheel_notch(input.position, duration, delta, input.now) && started {
                        output.wheel_started = true;
                    }
                }
            }
            if state.is_scrubbing() {
                // Keep frames coming so the spring glides even without events.
                ui.ctx().request_repaint();
                let geometry = TrackGeometry::from_rect(rect);
                if let Some(update) = state.update(pointer, geometry, duration, input.now) {
                    output.preview = Some(SeekPreview { time: update.time });
                    if update.released {
                        output.wheel_released = true;
                        output.commit = Some(clamp_seek_target(
                            state.finish().unwrap_or(update.time),
                            duration,
                        ));
                    }
                }
            }
            if state.is_scrubbing()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                output.cancel_restore = state.cancel();
            }
            if response.drag_stopped() {
                if let Some(target) = state.finish() {
                    output.commit = Some(clamp_seek_target(target, duration));
                    output.drag_released = true;
                }
            }
            if response.has_focus() && !state.is_dragging() {
                let pressed = |ui: &mut egui::Ui, key: egui::Key| {
                    ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key))
                };
                if pressed(ui, egui::Key::ArrowUp) {
                    output.commit = Some(step_target(input.position, input.config.page_step, duration));
                } else if pressed(ui, egui::Key::ArrowDown) {
                    output.commit = Some(step_target(input.position, -input.config.page_step, duration));
                } else {
                    let digits = [
                        (0, egui::Key::Num0),
                        (1, egui::Key::Num1),
                        (2, egui::Key::Num2),
                        (3, egui::Key::Num3),
                        (4, egui::Key::Num4),
                        (5, egui::Key::Num5),
                        (6, egui::Key::Num6),
                        (7, egui::Key::Num7),
                        (8, egui::Key::Num8),
                        (9, egui::Key::Num9),
                    ];
                    for (digit, key) in digits {
                        if pressed(ui, key) {
                            output.commit = percent_target(digit, duration);
                            break;
                        }
                    }
                }
            }
            if response.clicked() || response.drag_started() {
                response.request_focus();
            }
        }

        let hovered_or_scrubbing = response.hovered() || state.is_scrubbing();
        let track_height = if hovered_or_scrubbing {
            input.config.track_hover_height
        } else {
            input.config.track_height
        };
        let geometry = TrackGeometry::from_rect(rect);
        let value = if state.is_scrubbing() {
            state
                .shown()
                .unwrap_or_else(|| fraction(input.position, duration))
        } else {
            fraction(input.position, duration)
        };
        let shadow = state
            .origin()
            .map(|origin| (fraction(origin, duration), value));
        paint_seek_track(
            ui.painter(),
            rect,
            value,
            TrackStyle {
                visuals: &visuals,
                enabled,
                height: track_height,
                shadow,
            },
            &input,
        );
        if enabled {
            let radius = if hovered_or_scrubbing {
                THUMB_RADIUS_ACTIVE
            } else {
                THUMB_RADIUS
            };
            ui.painter().circle_filled(
                Pos2::new(rect.min.x + rect.width() * value, rect.center().y),
                radius,
                Color32::WHITE,
            );
        }
        response.widget_info(|| {
            egui::WidgetInfo::slider(
                enabled,
                f64::from(value),
                format!(
                    "{} / {}",
                    format_time_fixed(input.position),
                    format_time_fixed(duration)
                ),
            )
        });
        if enabled {
            let seeking = response.hovered() || state.is_dragging();
            let tooltip = if state.is_dragging() {
                // Follow the painted thumb, not the raw cursor, so the label
                // glides with the circle.
                Some((
                    geometry.x_at(value),
                    position_from_fraction(value, duration),
                ))
            } else {
                response
                    .hover_pos()
                    .map(|pos| (pos.x, target_from_pointer(pos.x, rect, duration)))
            };
            if seeking {
                if let Some((x, time)) = tooltip {
                    // Hover previews only inform the tooltip/thumbnail; the
                    // video is never seeked just because the pointer is over
                    // the bar. While a scrub runs, its update owns `preview`.
                    // On the release frame the scrub has just ended, so it
                    // must keep owning it: otherwise the hover time would
                    // replace the wheel target the commit is based on.
                    if !state.is_scrubbing()
                        && !output.drag_released
                        && !output.wheel_released
                    {
                        output.preview = Some(SeekPreview { time });
                    }
                    // Only a current image is shown, and its time is what the
                    // label claims: what you see is what a click gets. Static
                    // cover art (single frame far from the hover position) must
                    // not override the actual hover time.
                    let image = input.preview_image;
                    let label_time = image
                        .filter(|image| (image.time - time).abs() <= 30.0)
                        .map(|image| image.time)
                        .unwrap_or(time);
                    // The app tracks the real pointer time (to request the
                    // image under it) - never the image's own time, which
                    // would pin the preview to the first image forever.
                    output.cursor_time = Some(time);
                    show_seek_tooltip(
                        ui.ctx(),
                        SeekTooltip {
                            anchor: Pos2::new(x, rect.top()),
                            time: label_time,
                            chapters: input.chapters,
                            thumbnail: image.map(|image| image.texture),
                            video_rect: input.video_rect,
                            bottom: input.tooltip_bottom.unwrap_or(rect.top() - 4.0),
                            accent: visuals.selection.bg_fill,
                        },
                    );
                }
            }
        } else if let Some(hint) = input.disabled_hint {
            response.on_hover_text(hint);
        }

        let (total_rect, _) = ui.allocate_exact_size(
            egui::vec2(total_width, HIT_HEIGHT),
            egui::Sense::hover(),
        );
        ui.painter().text(
            total_rect.right_center(),
            egui::Align2::RIGHT_CENTER,
            &total_text,
            font,
            text_color,
        );
    });

    output
}
