//! Video surface: mpv render underlay (egui PaintCallback) and mouse gesture
//! port (single-click play/pause, double-click fullscreen, Ctrl+wheel zoom,
//! drag-to-pan, right-click context menu).

use std::sync::Arc;
use std::time::Instant;

use egui::{Pos2, Rect, Vec2};

use crate::player::renderer::RenderHandle;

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
    drag_distance: f32,
    press_pos: Option<Pos2>,
    dragging: bool,
    last_pos: Option<Pos2>,
    zoomed: bool,
}

impl ClickGestureRecognizer {
    pub fn new() -> Self {
        Self::with_drag_distance(4.0)
    }

    pub fn with_drag_distance(drag_distance: f32) -> Self {
        Self {
            drag_distance,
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

    /// A click (press and release without dragging) toggles play/pause
    /// IMMEDIATELY: waiting to rule out a double click added 400 ms, and when
    /// paused no mpv events repaint, so the wait was even longer there.
    /// A double click toggles twice (net no change) and then goes fullscreen.
    pub fn release(&mut self, pos: Pos2, _now: Instant) -> Option<Gesture> {
        let was_dragging = self.dragging;
        let start = self.press_pos.take();
        self.last_pos = None;
        self.dragging = false;
        if was_dragging {
            return None;
        }
        let start = start?;
        (start.distance(pos) <= self.drag_distance).then_some(Gesture::TogglePlayPause)
    }

    /// The second click of a double click: fullscreen (the two immediate
    /// toggles have already cancelled each other out).
    pub fn double_click(&mut self) -> Option<Gesture> {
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

}

impl Default for ClickGestureRecognizer {
    fn default() -> Self {
        Self::new()
    }
}

/// Zoom/fade animation of the center play indicator: 0 = hidden (playing),
/// 1 = fully shown (paused). Exponential approach: smooth, no overshoot, and
/// a reversal mid-way continues from the current value instead of jumping.
#[derive(Debug, Clone, Copy, Default)]
pub struct PauseIndicator {
    value: f32,
    last: Option<Instant>,
}

impl PauseIndicator {
    /// Scale at value 0: it grows in from a smaller circle.
    const SCALE_MIN: f32 = 0.55;
    /// Time constants: zooming in is a bit softer than dismissing.
    const TAU_IN: f32 = 0.07;
    const TAU_OUT: f32 = 0.05;
    const SNAP: f32 = 0.001;

    /// Follow the playback state; call once per frame.
    pub fn update(&mut self, now: Instant, playing: bool) {
        let dt = self
            .last
            .map(|last| now.saturating_duration_since(last).as_secs_f32())
            .unwrap_or(0.0);
        self.last = Some(now);
        let target = if playing { 0.0 } else { 1.0 };
        let tau = if target > self.value {
            Self::TAU_IN
        } else {
            Self::TAU_OUT
        };
        self.value = advance(self.value, target, dt, tau);
    }

    /// Still moving: the caller keeps repainting.
    pub fn is_animating(&self) -> bool {
        self.value > Self::SNAP && self.value < 1.0 - Self::SNAP
    }

    fn scale(&self) -> f32 {
        Self::SCALE_MIN + (1.0 - Self::SCALE_MIN) * self.value
    }

    fn alpha(&self) -> f32 {
        self.value.clamp(0.0, 1.0)
    }
}

/// One exponential-approach step, snapped when close enough.
fn advance(value: f32, target: f32, dt: f32, tau: f32) -> f32 {
    if dt <= 0.0 || tau <= 0.0 {
        return value;
    }
    let next = target + (value - target) * (-dt / tau).exp();
    if (next - target).abs() < 0.001 {
        target
    } else {
        next
    }
}

/// Center play indicator over the video picture: the theme's play icon on
/// the control panel's background, shown while paused. `background` is the
/// same colour the control panel paints this frame, so it follows the theme
/// (and the overlay opacity) too.
pub fn paint_pause_indicator(
    ui: &egui::Ui,
    picture: Rect,
    indicator: &PauseIndicator,
    background: egui::Color32,
) {
    let alpha = indicator.alpha();
    if alpha <= 0.01 {
        return;
    }
    let radius = (picture.height() * 0.09).clamp(20.0, 64.0) * indicator.scale();
    let center = picture.center();
    let visuals = ui.visuals();
    let painter = ui.painter();
    // A plain filled disc, no outline.
    painter.circle_filled(center, radius, background.gamma_multiply(alpha));
    crate::ui::icons::draw_icon(
        ui,
        "play",
        Rect::from_center_size(center, Vec2::splat(radius * 1.2)),
        visuals.widgets.inactive.fg_stroke.color.gamma_multiply(alpha),
    );
}

/// Whether a raw egui event should feed the video gesture recognizer. The
/// source recognizer lives on the video widget, not the whole window, so
/// presses and wheel events only count inside the video rect *and* when the
/// video is the topmost layer there (a dialog or menu over the video owns the
/// pointer). `blocked` excludes an overlay panel drawn on top of the video.
/// Releases and moves pass through so a drag that leaves the widget still
/// tracks.
pub fn event_hits_video(
    rect: egui::Rect,
    event: &egui::Event,
    pointer: Option<Pos2>,
    top_layer_at: &dyn Fn(Pos2) -> bool,
    blocked: egui::Rect,
) -> bool {
    let over_video = |pos: Pos2| rect.contains(pos) && !blocked.contains(pos) && top_layer_at(pos);
    match event {
        egui::Event::PointerButton { pos, pressed, .. } => !*pressed || over_video(*pos),
        egui::Event::PointerMoved(_) => true,
        egui::Event::MouseWheel { .. } => pointer.is_some_and(over_video),
        _ => false,
    }
}

/// Paint the mpv video as an underlay inside the given Ui. egui paints its
/// chrome afterwards, on top. `video_timer`, when present, records the paint
/// callback duration for the performance harness.
/// `resize` is set while a panel edge is dragged: mpv keeps its render size
/// (reconfiguration stalls) and the frame is scaled into the changing area,
/// with the picture mapped to where it would be at the new size.
pub fn paint_video(
    ui: &mut egui::Ui,
    renderer: Option<RenderHandle>,
    video_timer: Option<Arc<crate::perf::VideoTimer>>,
    resize: Option<crate::player::renderer::Resize>,
) {
    let Some(handle) = renderer else {
        // Do NOT use centered_and_justified here: it consumes the whole Ui
        // height and pushes the transport/control panels below the window.
        ui.label("Video renderer not ready");
        return;
    };
    let rect = ui.max_rect();
    // The letterbox must be black, not the panel color: while resizing the
    // blit only covers the picture, never the whole area.
    ui.painter().rect_filled(rect, 0.0, egui::Color32::BLACK);
    let callback = egui_glow::CallbackFn::new(move |info, painter| {
        let started = video_timer.as_ref().map(|_| Instant::now());
        let scale = info.pixels_per_point;
        let x = (info.viewport.min.x * scale).round() as i32;
        let top = (info.viewport.min.y * scale).round() as i32;
        let w = (info.viewport.width() * scale).round().max(1.0) as i32;
        let h = (info.viewport.height() * scale).round().max(1.0) as i32;
        // GL's origin is bottom-left.
        let y = info.screen_size_px[1] as i32 - (top + h);
        let _ = handle.render(
            painter.gl(),
            crate::player::renderer::VideoRect {
                x,
                y,
                width: w,
                height: h,
            },
            resize,
        );
        if let (Some(timer), Some(started)) = (&video_timer, started) {
            timer.store(started.elapsed());
        }
    });
    ui.painter().add(egui::PaintCallback {
        rect,
        callback: Arc::new(callback),
    });
}

/// Letterbox a texture of `size` inside `area`, keeping its aspect ratio.
pub fn fit_contain(area: egui::Rect, size: Vec2) -> egui::Rect {
    if size.x <= 0.0 || size.y <= 0.0 || area.width() <= 0.0 || area.height() <= 0.0 {
        return area;
    }
    let scale = (area.width() / size.x).min(area.height() / size.y);
    egui::Rect::from_center_size(area.center(), size * scale)
}

/// Exact picture rect (in points) inside the video surface from mpv's integer
/// margins. `None` when mpv's numbers describe a different surface size (they
/// lag behind a resize): the caller then falls back to a float fit.
pub fn picture_rect(
    surface: Rect,
    picture: crate::player::VideoPicture,
    pixels_per_point: f32,
) -> Option<Rect> {
    let scale = pixels_per_point.max(1e-6);
    let expected = surface.size() * scale;
    let matches = |actual: i64, expected: f32| (actual as f32 - expected).abs() <= 1.0;
    if !matches(picture.surface_width, expected.x)
        || !matches(picture.surface_height, expected.y)
    {
        return None;
    }
    let points = |px: i64| px as f32 / scale;
    Some(Rect::from_min_max(
        Pos2::new(
            surface.left() + points(picture.margin_left),
            surface.top() + points(picture.margin_top),
        ),
        Pos2::new(
            surface.right() - points(picture.margin_right),
            surface.bottom() - points(picture.margin_bottom),
        ),
    ))
}

/// Paint a thumbnail over the video surface while scrubbing. It must be
/// indistinguishable from the video frame: the same black letterbox around
/// the same picture rect, square corners - only the resolution is lower.
/// `picture` is mpv's exact rect when known; otherwise it is fitted.
pub fn paint_thumbnail(ui: &mut egui::Ui, texture: &egui::TextureHandle, picture: Option<Rect>) {
    let rect = ui.max_rect();
    // Same black as mpv's letterbox bars: the overlay replaces the video, so
    // the surrounding area must not show the panel color instead.
    ui.painter().rect_filled(rect, 0.0, egui::Color32::BLACK);
    // Exactly the video picture rect, no padding and no rounding: switching
    // overlay -> video moves nothing.
    let picture = picture.unwrap_or_else(|| fit_contain(rect, texture.size_vec2()));
    ui.painter().add(
        egui::epaint::RectShape::filled(picture, egui::CornerRadius::ZERO, egui::Color32::WHITE)
            .with_texture(
                texture.id(),
                egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            ),
    );
}

#[cfg(test)]
#[path = "../tests/ui/video_surface.rs"]
mod tests;
