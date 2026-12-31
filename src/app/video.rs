//! Video surface: the central panel painting (video frame, thumbnail overlay,
//! pause indicator) and the pointer-event filter that feeds the gesture
//! recognizer.

use std::time::{Duration, Instant};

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

/// Keeps mpv's render size stable while the video surface is being resized so
/// mpv does not reconfigure its output on every frame (64-140 ms stalls), then
/// reconfigures once after the size settles. The video keeps playing at the
/// stable size; only the display is scaled. A resize counts when the video size
/// changes with the pointer down (playlist separator/panel drag) or when the
/// viewport/window size changes (native window resize, including height-only
/// and pointer-up cases), or while a resize is already active. A one-off layout
/// change with neither the pointer down nor a viewport change is not held.
#[derive(Debug, Clone)]
pub struct ResizeTracker {
    last_video_size: Option<egui::Vec2>,
    last_window_size: Option<egui::Vec2>,
    last_change: Option<Instant>,
    resizing: bool,
    debounce: Duration,
    epsilon: f32,
}

impl ResizeTracker {
    pub fn new(debounce: Duration) -> Self {
        Self {
            last_video_size: None,
            last_window_size: None,
            last_change: None,
            resizing: false,
            debounce,
            epsilon: 0.5,
        }
    }

    /// Update with the current video surface size, viewport size, pointer state
    /// and frame time. Returns true while the renderer should keep the last mpv
    /// render size and scale the blit (video keeps playing); false lets the
    /// renderer reconfigure to the exact size (once the size has settled).
    pub fn update(
        &mut self,
        video_size: egui::Vec2,
        window_size: Option<egui::Vec2>,
        pointer_down: bool,
        now: Instant,
    ) -> bool {
        let differs = |a: egui::Vec2, b: egui::Vec2| {
            (a - b).x.abs() > self.epsilon || (a - b).y.abs() > self.epsilon
        };

        let video_changed = self
            .last_video_size
            .is_some_and(|prev| differs(prev, video_size));
        let window_changed = match (self.last_window_size, window_size) {
            (Some(prev), Some(curr)) => differs(prev, curr),
            _ => false,
        };

        // Baseline every frame so sub-pixel jitter does not accumulate.
        self.last_video_size = Some(video_size);
        self.last_window_size = window_size;

        let size_changed = video_changed || window_changed;
        if size_changed && (pointer_down || window_changed || self.resizing) {
            self.resizing = true;
            self.last_change = Some(now);
        } else if self.resizing && !size_changed {
            let settled = self
                .last_change
                .is_none_or(|at| now.saturating_duration_since(at) >= self.debounce);
            if settled {
                self.resizing = false;
            }
        }
        self.resizing
    }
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
    pub(crate) resize_tracker: &'a mut ResizeTracker,
    pub(crate) now: Instant,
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
        resize_tracker,
        now,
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
                    // While the video surface is being resized (window,
                    // playlist separator, native/viewport), keep mpv's render
                    // size stable and scale the blit: mpv reconfigures its
                    // output on every size change, which was the 64-140 ms
                    // stall. The video keeps playing; only the display scales.
                    let video_size = ui.max_rect().size();
                    let window_size =
                        ui.input(|input| input.viewport().outer_rect.map(|rect| rect.size()));
                    let pointer_down = ui.input(|input| input.pointer.any_down());
                    let resizing =
                        resize_tracker.update(video_size, window_size, pointer_down, now);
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

#[cfg(test)]
#[path = "../tests/app/video.rs"]
mod tests;
