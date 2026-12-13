//! Composition root: `VidCraftApp` (plain struct) and the thin eframe run
//! loop. Menus, toolbars, status bar, video underlay, transport and seek
//! bar are built from ActionMetadata / pure policy modules.

use std::ffi::{c_void, CStr};
use std::sync::Arc;
use std::time::Instant;

use crate::actions::CheckableState;
use crate::ui::title_bar::TitleBarState;
use crate::notify::NotificationCenter;
use crate::theme::{self, AppearanceMode, ThemeId, Tokens};
use crate::player::renderer::Renderer;
use crate::player::Player;
use crate::settings::Settings;
use crate::ui::video_surface::{ClickGestureRecognizer, Gesture, MouseButton};

type ProcAddress = Arc<dyn Fn(&CStr) -> *const c_void + Send + Sync>;

/// Plain composition-root struct. `renderer` is declared before `player` so
/// the render context is freed before the mpv handle (render.h requirement).
pub struct VidCraftApp {
    renderer: Option<Renderer>,
    player: Player,
    settings: Settings,
    path: Option<String>,
    checkables: CheckableState,
    notifications: NotificationCenter,
    gl: Option<Arc<glow::Context>>,
    proc_address: Option<ProcAddress>,
    gesture: ClickGestureRecognizer,
    last_seek_emit: Option<Instant>,
    ab_loop: Option<(f64, f64)>,
    zoom: f64,
    title_bar_state: TitleBarState,
    applied_theme: Option<(ThemeId, bool)>,
    tokens: Tokens,
}

impl VidCraftApp {
    pub fn new(settings: Settings, mut player: Player) -> Self {
        // Restore the saved audio state on startup (settings are Phase 6
        // prefs; the volume slider persists them from the control panel).
        let volume = settings.get_int("volume").unwrap_or(100) as i32;
        let mute = settings.get_bool("mute").unwrap_or(false);
        let _ = player.set_volume(volume);
        let _ = player.set_mute(mute);
        let mut checkables = CheckableState::new();
        checkables.mute = mute;
        Self {
            renderer: None,
            player,
            settings,
            path: None,
            checkables,
            notifications: NotificationCenter::new(),
            gl: None,
            proc_address: None,
            gesture: ClickGestureRecognizer::new(),
            last_seek_emit: None,
            ab_loop: None,
            zoom: 1.0,
            title_bar_state: TitleBarState::default(),
            applied_theme: None,
            tokens: theme::tokens_for(ThemeId::ProMedium),
        }
    }

    pub fn with_path(mut self, path: Option<String>) -> Self {
        self.path = path;
        self
    }

    /// Attach the GL context and proc-address loader supplied by eframe,
    /// then create the mpv render context.
    pub fn attach_gl(&mut self, gl: Option<Arc<glow::Context>>, loader: Option<ProcAddress>) {
        self.gl = gl;
        self.proc_address = loader.clone();
        if self.renderer.is_none() {
            let handle = self.player.raw_handle();
            if !handle.is_null() {
                if let Some(loader) = loader {
                    match Renderer::new(handle, loader) {
                        Ok(renderer) => self.renderer = Some(renderer),
                        Err(status) => {
                            self.notifications.push(status.message(), crate::notify::Severity::Error, Instant::now());
                        }
                    }
                }
            }
        }
    }

    fn apply_gesture(&mut self, gesture: Gesture, ui: &mut egui::Ui) {
        match gesture {
            Gesture::TogglePlayPause => {
                let _ = self.player.toggle_play_pause();
            }
            Gesture::ToggleFullscreen => {
                let current = self.checkables.get("video.fullscreen").unwrap_or(false);
                let next = !current;
                self.checkables.set("video.fullscreen", next);
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Fullscreen(next));
            }
            Gesture::ZoomStep(step) => {
                // mpv video-zoom is relative: 1.0 = fit; step is +/-1.
                let current = self.zoom;
                let next = (current + step as f64).max(0.0);
                self.zoom = next;
                let _ = self.player.set_video_zoom(next + 1.0);
                self.gesture.set_zoomed(next > 0.0);
            }
            Gesture::Pan(dx, dy) => {
                let _ = self.player.set_video_pan((dx / 100.0) as f64, (-dy / 100.0) as f64);
            }
            Gesture::ContextMenu => {
                // Context menu actions are wired in Phase 6 (dialogs).
            }
        }
    }
}

impl eframe::App for VidCraftApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let now = Instant::now();
        self.notifications.expire(now);
        self.notifications
            .set_hidden(self.checkables.minimal_mode || self.checkables.fullscreen);

        if let Some(renderer) = &self.renderer {
            if renderer.take_update() {
                ui.ctx().request_repaint();
            }
        }

        // Resolve and apply the PhotoCraft-style appearance every time the
        // saved mode/slots (or the OS appearance in Auto) change.
        let system_light = ui.ctx().system_theme().map(|t| t == egui::Theme::Light);
        let mode = AppearanceMode::parse(self.settings.get("interface/appearanceMode").unwrap_or("dark"))
            .unwrap_or(AppearanceMode::Dark);
        let light = ThemeId::parse_in(self.settings.get("interface/lightTheme").unwrap_or("craft.pro"), false)
            .unwrap_or(ThemeId::ProLight);
        let dark = ThemeId::parse_in(self.settings.get("interface/darkTheme").unwrap_or("craft.artcraft"), true)
            .unwrap_or(ThemeId::ProMedium);
        let (theme_id, is_dark) = theme::resolve(mode, system_light, light, dark);
        if self.applied_theme != Some((theme_id, is_dark)) {
            self.tokens = theme::tokens_for(theme_id);
            theme::apply(ui.ctx(), self.tokens);
            self.applied_theme = Some((theme_id, is_dark));
        }

        // Self-drawn window chrome (borderless window, custom title bar).
        crate::ui::title_bar::title_bar(
            ui,
            frame,
            "VidCraft",
            &mut self.checkables,
            &mut self.title_bar_state,
            &mut self.settings,
            &self.tokens,
        );

        if self.checkables.toolbars {
            egui::Panel::top("toolbar").show(ui, |ui| {
                crate::ui::toolbar::toolbars_ui(
                    &mut self.checkables,
                    ui,
                    self.player.state() == crate::player::types::PlaybackState::Playing,
                );
            });
        }
        if self.checkables.status_bar {
            egui::Panel::bottom("status").show(ui, |ui| {
                crate::ui::status_bar::status_bar(&self.notifications, ui);
            });
        }

        // Control panel sits above the status bar at the bottom edge.
        // Inside it the seek bar is drawn above the transport buttons.
        egui::Panel::bottom("control-panel").show(ui, |ui| {
            crate::ui::control_panel::control_panel_ui(ui, 0.85, false, |ui| {
                let seek_step = self.settings.get_f64("playback/seekStep").unwrap_or(10.0);
                if let Some(request) = crate::ui::seek_bar::seek_bar_ui(
                    ui,
                    self.player.position(),
                    self.player.duration(),
                    self.ab_loop,
                    seek_step,
                ) {
                    let throttle = std::time::Duration::from_millis(250);
                    if request.immediate
                        || crate::ui::seek_bar::should_emit(self.last_seek_emit, now, throttle)
                    {
                        self.last_seek_emit = Some(now);
                        let _ = self.player.seek_absolute(request.target, false);
                    }
                }
                let playing =
                    self.player.state() == crate::player::types::PlaybackState::Playing;
                let changes = crate::ui::transport_panel::transport_panel(
                    &mut self.checkables,
                    ui,
                    playing,
                    self.player.volume(),
                );
                if let Some(volume) = changes.volume {
                    let _ = self.player.set_volume(volume);
                }
                if changes.volume_committed {
                    self.settings.set("volume", self.player.volume());
                    let _ = self.settings.save();
                }
                if let Some(mute) = changes.mute {
                    let _ = self.player.set_mute(mute);
                    self.settings.set("mute", mute);
                    let _ = self.settings.save();
                }
            });
        });
        egui::CentralPanel::default().show(ui, |ui| {
            crate::ui::video_surface::paint_video(
                ui,
                self.renderer.as_ref().map(|r| r.handle()),
                self.proc_address.clone(),
            );

            // Feed pointer events from egui into the gesture recognizer.
            let events: Vec<egui::Event> = ui.input(|input| input.events.clone());
            let ctrl = ui.input(|input| input.modifiers.ctrl);
            let mut gestures = Vec::new();
            for event in events {
                match event {
                    egui::Event::PointerButton { pos, button, pressed, .. } => {
                        let kind = if button == egui::PointerButton::Primary {
                            MouseButton::Left
                        } else {
                            MouseButton::Right
                        };
                        if pressed {
                            if let Some(g) = self.gesture.press(kind, pos) {
                                gestures.push(g);
                            }
                        } else if let Some(g) = self.gesture.release(pos, now) {
                            gestures.push(g);
                        }
                    }
                    egui::Event::PointerMoved(pos) => {
                        if let Some(g) = self.gesture.pointer_move(pos) {
                            gestures.push(g);
                        }
                    }
                    egui::Event::MouseWheel { delta, .. } => {
                        if let Some(g) = self.gesture.wheel(delta.y, ctrl) {
                            gestures.push(g);
                        }
                    }
                    _ => {}
                }
            }
            let response = ui.interact(
                ui.max_rect(),
                ui.id().with("video-gestures"),
                egui::Sense::click_and_drag(),
            );
            if response.double_clicked() {
                if let Some(g) = self.gesture.double_click() {
                    gestures.push(g);
                }
            }
            if let Some(g) = self.gesture.finish_single_click(now) {
                gestures.push(g);
            }
            for gesture in gestures {
                self.apply_gesture(gesture, ui);
            }

            if let Some(path) = &self.path {
                ui.label(format!("Pending open: {path}"));
            }
        });

        crate::ui::title_bar::resize_handles(ui);
    }
}

/// Run the egui app with the given settings, optional startup file path,
/// fullscreen flag and initialized player backend.
pub fn run(settings: Settings, path: Option<String>, fullscreen_at_startup: bool, player: Player) {
    // The whole window frame is drawn by egui (PhotoCraft-style), so the
    // native decorations are disabled and custom resize handles are used.
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_decorations(false)
        .with_inner_size([900.0, 600.0]);
    if fullscreen_at_startup {
        viewport = viewport.with_fullscreen(true);
    }
    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let result = eframe::run_native(
        "vidcraft",
        native_options,
        Box::new(move |cc| {
            crate::fonts::install(&cc.egui_ctx);
            let mut app = VidCraftApp::new(settings, player).with_path(path);
            app.attach_gl(cc.gl.clone(), cc.get_proc_address.clone());
            Ok(Box::new(app))
        }),
    );
    if let Err(error) = result {
        eprintln!("vidcraft: failed to start window: {error}");
        std::process::exit(1);
    }
}
