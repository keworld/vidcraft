//! Video surface: mpv render underlay (egui PaintCallback) and mouse gesture
//! port (single-click play/pause, double-click fullscreen, Ctrl+wheel zoom,
//! drag-to-pan, right-click context menu).

use std::ffi::{c_void, CStr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Pos2, Vec2};
use glow::HasContext;

use crate::player::renderer::RenderHandle;

type ProcAddress = Arc<dyn Fn(&CStr) -> *const c_void + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gesture {
    TogglePlayPause,
    ToggleFullscreen,
    ZoomStep(f32),
    Pan(f32, f32),
    ContextMenu,
}

/// GL-free gesture recognizer (port of ClickGestureRecognizer). Unit-testable
/// without a window or GL context.
#[derive(Debug, Clone)]
pub struct ClickGestureRecognizer {
    double_click_interval: Duration,
    drag_distance: f32,
    pending_single: Option<Instant>,
    press_pos: Option<Pos2>,
    dragging: bool,
    last_pos: Option<Pos2>,
    zoomed: bool,
}

impl ClickGestureRecognizer {
    pub fn new() -> Self {
        Self::with_timings(Duration::from_millis(400), 4.0)
    }

    pub fn with_timings(double_click_interval: Duration, drag_distance: f32) -> Self {
        Self {
            double_click_interval,
            drag_distance,
            pending_single: None,
            press_pos: None,
            dragging: false,
            last_pos: None,
            zoomed: false,
        }
    }

    /// Drag-to-pan only applies while the video is zoomed (source behavior).
    pub fn set_zoomed(&mut self, zoomed: bool) {
        self.zoomed = zoomed;
    }

    pub fn press(&mut self, button: MouseButton, pos: Pos2) -> Option<Gesture> {
        if button == MouseButton::Right {
            return Some(Gesture::ContextMenu);
        }
        self.press_pos = Some(pos);
        self.last_pos = Some(pos);
        self.dragging = false;
        None
    }

    pub fn release(&mut self, pos: Pos2, now: Instant) -> Option<Gesture> {
        let was_dragging = self.dragging;
        let start = self.press_pos.take();
        self.last_pos = None;
        self.dragging = false;
        if was_dragging {
            return None;
        }
        if let Some(start) = start {
            if start.distance(pos) <= self.drag_distance {
                self.pending_single = Some(now);
            }
        }
        None
    }

    /// Called when the single-click one-shot timer elapses.
    pub fn finish_single_click(&mut self, now: Instant) -> Option<Gesture> {
        if let Some(at) = self.pending_single {
            if now.duration_since(at) >= self.double_click_interval {
                self.pending_single = None;
                return Some(Gesture::TogglePlayPause);
            }
        }
        None
    }

    /// A double click cancels the pending single click and toggles fullscreen.
    pub fn double_click(&mut self) -> Option<Gesture> {
        self.pending_single = None;
        Some(Gesture::ToggleFullscreen)
    }

    pub fn pointer_move(&mut self, pos: Pos2) -> Option<Gesture> {
        if let Some(start) = self.press_pos {
            if start.distance(pos) > self.drag_distance {
                self.dragging = true;
            }
        }
        if self.dragging && self.zoomed {
            let delta = self.last_pos.map(|last| pos - last).unwrap_or(Vec2::ZERO);
            self.last_pos = Some(pos);
            return Some(Gesture::Pan(delta.x, delta.y));
        }
        self.last_pos = Some(pos);
        None
    }

    /// Ctrl+wheel steps zoom; plain wheel is ignored (video surface).
    pub fn wheel(&self, delta_y: f32, ctrl: bool) -> Option<Gesture> {
        if ctrl && delta_y != 0.0 {
            Some(Gesture::ZoomStep(if delta_y > 0.0 { 1.0 } else { -1.0 }))
        } else {
            None
        }
    }

    pub fn cancel(&mut self) {
        self.pending_single = None;
        self.press_pos = None;
        self.last_pos = None;
        self.dragging = false;
    }
}

impl Default for ClickGestureRecognizer {
    fn default() -> Self {
        Self::new()
    }
}

/// Paint the mpv video as an underlay inside the given Ui. egui paints its
/// chrome afterwards, on top.
pub fn paint_video(
    ui: &mut egui::Ui,
    renderer: Option<RenderHandle>,
    get_proc_address: Option<ProcAddress>,
) {
    // Keep the GL proc-address loader alive for the lifetime of the callback.
    let _loader = get_proc_address;
    let Some(handle) = renderer else {
        // Do NOT use centered_and_justified here: it consumes the whole Ui
        // height and pushes the transport/control panels below the window.
        ui.label("Video renderer not ready");
        return;
    };
    let rect = ui.max_rect();
    let ppi = ui.ctx().pixels_per_point();
    let fb_h = (ui.ctx().content_rect().height() * ppi).round() as i32;
    let callback = egui_glow::CallbackFn::new(move |info, painter| {
        let scale = info.pixels_per_point;
        let x = (info.viewport.min.x * scale).round() as i32;
        let y = (info.viewport.min.y * scale).round() as i32;
        let w = (info.viewport.width() * scale).round().max(1.0) as i32;
        let h = (info.viewport.height() * scale).round().max(1.0) as i32;
        let gl_bottom_y = fb_h - (y + h);
        let gl = painter.gl();
        unsafe {
            gl.viewport(x, gl_bottom_y, w, h);
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(x, gl_bottom_y, w, h);
        }
        let _ = handle.render(x, y, w, h, fb_h);
        unsafe {
            gl.disable(glow::SCISSOR_TEST);
        }
    });
    ui.painter().add(egui::PaintCallback {
        rect,
        callback: Arc::new(callback),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recognizer() -> (ClickGestureRecognizer, Instant) {
        (ClickGestureRecognizer::new(), Instant::now())
    }

    #[test]
    fn single_click_fires_after_interval() {
        let (mut gesture, now) = recognizer();
        let pos = Pos2::new(10.0, 10.0);
        assert_eq!(gesture.press(MouseButton::Left, pos), None);
        assert_eq!(gesture.release(pos, now), None);
        assert_eq!(gesture.finish_single_click(now), None);
        assert_eq!(
            gesture.finish_single_click(now + Duration::from_millis(400)),
            Some(Gesture::TogglePlayPause)
        );
    }

    #[test]
    fn double_click_suppresses_single_click() {
        let (mut gesture, now) = recognizer();
        let pos = Pos2::new(10.0, 10.0);
        gesture.press(MouseButton::Left, pos);
        gesture.release(pos, now);
        assert_eq!(gesture.double_click(), Some(Gesture::ToggleFullscreen));
        assert_eq!(
            gesture.finish_single_click(now + Duration::from_secs(1)),
            None
        );
    }

    #[test]
    fn drag_when_zoomed_pans() {
        let (mut gesture, _now) = recognizer();
        gesture.set_zoomed(true);
        let start = Pos2::new(10.0, 10.0);
        gesture.press(MouseButton::Left, start);
        assert_eq!(gesture.pointer_move(Pos2::new(30.0, 10.0)), Some(Gesture::Pan(20.0, 0.0)));
        assert_eq!(gesture.pointer_move(Pos2::new(35.0, 14.0)), Some(Gesture::Pan(5.0, 4.0)));
    }

    #[test]
    fn drag_when_fit_does_not_pan() {
        let (mut gesture, _now) = recognizer();
        gesture.press(MouseButton::Left, Pos2::new(10.0, 10.0));
        assert_eq!(gesture.pointer_move(Pos2::new(30.0, 10.0)), None);
    }

    #[test]
    fn ctrl_wheel_zooms_and_right_click_opens_menu() {
        let (mut gesture, _now) = recognizer();
        assert_eq!(gesture.wheel(1.0, true), Some(Gesture::ZoomStep(1.0)));
        assert_eq!(gesture.wheel(-1.0, true), Some(Gesture::ZoomStep(-1.0)));
        assert_eq!(gesture.wheel(1.0, false), None);
        assert_eq!(
            gesture.press(MouseButton::Right, Pos2::ZERO),
            Some(Gesture::ContextMenu)
        );
    }
}
