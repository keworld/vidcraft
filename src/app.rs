//! Composition root: `VidCraftApp` (plain struct) and the thin eframe run
//! loop. Phase 0 renders an empty central panel; later phases add the
//! menu bar, toolbar, video underlay, transport and playlist panels.

use crate::settings::Settings;

/// Plain composition-root struct (holds the settings store for later phases).
pub struct VidCraftApp {
    settings: Settings,
    path: Option<String>,
}

impl VidCraftApp {
    pub fn new(settings: Settings) -> Self {
        Self { settings, path: None }
    }

    /// Record the optional startup file path (opened by later phases).
    pub fn with_path(mut self, path: Option<String>) -> Self {
        self.path = path;
        self
    }
}

impl eframe::App for VidCraftApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("VidCraft");
            if let Some(path) = &self.path {
                ui.label(format!("Pending open: {path}"));
            }
            if let Some(volume) = self.settings.get_int("volume") {
                ui.label(format!("volume: {volume}"));
            }
        });
    }
}

/// Run the egui app with the given settings, optional startup file path
/// and fullscreen flag.
pub fn run(settings: Settings, path: Option<String>, fullscreen_at_startup: bool) {
    let mut native_options = eframe::NativeOptions::default();
    if fullscreen_at_startup {
        native_options.viewport = native_options.viewport.with_fullscreen(true);
    }
    let app = VidCraftApp::new(settings).with_path(path);
    let result = eframe::run_native(
        "vidcraft",
        native_options,
        Box::new(|_cc| Ok(Box::new(app))),
    );
    if let Err(error) = result {
        eprintln!("vidcraft: failed to start window: {error}");
        std::process::exit(1);
    }
}
