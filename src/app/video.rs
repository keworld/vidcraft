//! Video surface: the central panel painting (video frame, thumbnail overlay,
//! pause indicator) and the pointer-event filter that feeds the gesture
//! recognizer.

use std::time::Instant;

use crate::player::renderer::Renderer;
use crate::player::VideoPicture;
use crate::ui::video_surface::{ClickGestureRecognizer, Gesture, MouseButton, PauseIndicator};

/// Pointer/event data captured from the video surface. It is processed after
/// every panel is drawn so the control-panel rect is exact when filtering
/// events (a click on the panel must never reach the video gestures).
pub(crate) struct VideoInput {
    pub(crate) rect: egui::Rect,
    events: Vec<egui::Event>,
    ctrl: bool,
    pointer: Option<egui::Pos2>,
    layer: egui::LayerId,
    response: egui::Response,
}

/// Everything the video surface paints this frame.
pub(crate) struct Surface<'a> {
    pub(crate) picture: Option<VideoPicture>,
    pub(crate) renderer: Option<&'a Renderer>,
    pub(crate) perf: Option<&'a crate::perf::PerfRecorder>,
    pub(crate) overlay_texture: Option<&'a egui::TextureHandle>,
    pub(crate) pause_indicator: &'a PauseIndicator,
    pub(crate) visualizer: &'a mut crate::app::visualizer::VisualizerController,
    /// Song title for the visualizer's fallback panel.
    pub(crate) title: &'a str,
    pub(crate) last_video_width: &'a mut Option<f32>,
    pub(crate) canvas: egui::Color32,
    pub(crate) panel_background: egui::Color32,
}

/// Paint the video surface for one frame and capture its input.
pub(crate) fn show(ui: &mut egui::Ui, surface: Surface<'_>) -> VideoInput {
    let Surface {
        picture,
        renderer,
        perf,
        overlay_texture,
        pause_indicator,
        visualizer,
        title,
        last_video_width,
        canvas,
        panel_background,
    } = surface;
    let central = egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(canvas))
        .show(ui, |ui| {
            match overlay_texture {
                Some(texture) => {
                    // mpv's own integer picture rect, so the overlay sits
                    // exactly on the video frame; a float fit can be 1 px
                    // off and the switch flashes. Falls back while mpv's
                    // numbers lag a resize.
                    let picture = picture.and_then(|picture| {
                        crate::ui::video_surface::picture_rect(
                            ui.max_rect(),
                            picture,
                            ui.pixels_per_point(),
                        )
                    });
                    crate::ui::video_surface::paint_thumbnail(ui, texture, picture)
                }
                None => {
                    // While the user drags a panel edge, mpv keeps its
                    // render size and the frame is scaled instead: mpv
                    // reconfigures its output on every size change, which
                    // was the remaining 64-140 ms stall.
                    let video_width = ui.max_rect().width();
                    let pointer_down = ui.input(|input| input.pointer.any_down());
                    let resizing = is_resizing(pointer_down, *last_video_width, video_width);
                    *last_video_width = Some(video_width);
                    let resize = resizing.then(|| crate::player::renderer::Resize {
                        margins: picture.map(|picture| {
                            (
                                picture.margin_top as i32,
                                picture.margin_bottom as i32,
                                picture.margin_left as i32,
                                picture.margin_right as i32,
                            )
                        }),
                    });
                    crate::ui::video_surface::paint_video(
                        ui,
                        renderer.map(|renderer| renderer.handle()),
                        perf.map(|perf| perf.video_timer()),
                        resize,
                    )
                }
            }
            // Audio visualizer: over the (black) video area of an audio-only
            // file, under the OSD and the control panel drawn afterwards.
            visualizer.paint(ui, ui.max_rect(), title);
            // Center play indicator (animated) over the video picture.
            let picture = picture
                .and_then(|picture| {
                    crate::ui::video_surface::picture_rect(
                        ui.max_rect(),
                        picture,
                        ui.pixels_per_point(),
                    )
                })
                .unwrap_or_else(|| ui.max_rect());
            crate::ui::video_surface::paint_pause_indicator(
                ui,
                picture,
                pause_indicator,
                panel_background,
            );
            // Capture input now; the gesture filter needs the final
            // control-panel rect, known only after every panel is drawn.
            let response = ui.interact(
                ui.max_rect(),
                ui.id().with("video-gestures"),
                egui::Sense::click_and_drag(),
            );
            VideoInput {
                rect: ui.max_rect(),
                events: ui.input(|input| input.events.clone()),
                ctrl: ui.input(|input| input.modifiers.ctrl),
                pointer: ui.input(|input| input.pointer.hover_pos()),
                layer: ui.layer_id(),
                response,
            }
        });
    central.inner
}

/// Filter this frame's events against the final control-panel rect and turn
/// them into gestures (clicks on the panel must never toggle playback).
pub(crate) fn gestures(
    input: VideoInput,
    gesture: &mut ClickGestureRecognizer,
    ctx: &egui::Context,
    control_rect: egui::Rect,
    now: Instant,
) -> Vec<Gesture> {
    let VideoInput {
        rect,
        events,
        ctrl,
        pointer,
        layer,
        response,
    } = input;
    let mut gestures = Vec::new();
    for event in events {
        // Only where the video is the topmost layer and no control panel
        // covers the pointer.
        let top_layer_at = |pos: egui::Pos2| ctx.layer_id_at(pos) == Some(layer);
        if !crate::ui::video_surface::event_hits_video(
            rect,
            &event,
            pointer,
            &top_layer_at,
            control_rect,
        ) {
            continue;
        }
        match event {
            egui::Event::PointerButton {
                pos,
                button,
                pressed,
                ..
            } => {
                let kind = if button == egui::PointerButton::Primary {
                    MouseButton::Left
                } else {
                    MouseButton::Right
                };
                if pressed {
                    if let Some(g) = gesture.press(kind, pos) {
                        gestures.push(g);
                    }
                } else if let Some(g) = gesture.release(pos, now) {
                    gestures.push(g);
                }
            }
            egui::Event::PointerMoved(pos) => {
                if let Some(g) = gesture.pointer_move(pos) {
                    gestures.push(g);
                }
            }
            egui::Event::MouseWheel { delta, .. } => {
                if let Some(g) = gesture.wheel(delta.y, ctrl) {
                    gestures.push(g);
                }
            }
            _ => {}
        }
    }
    let pointer_over_panel = pointer.is_some_and(|pos| control_rect.contains(pos));
    if !pointer_over_panel && response.double_clicked() {
        if let Some(g) = gesture.double_click() {
            gestures.push(g);
        }
    }
    gestures
}

/// A panel-edge drag: the video area changed while the pointer is down.
pub(super) fn is_resizing(pointer_down: bool, last_width: Option<f32>, width: f32) -> bool {
    pointer_down && last_width.is_some_and(|last| (last - width).abs() > 0.5)
}

#[cfg(test)]
#[path = "../tests/app/video.rs"]
mod tests;
