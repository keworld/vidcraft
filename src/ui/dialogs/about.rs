//! About dialog.

use super::{centered, DialogsState};

pub(super) fn show_about(ctx: &egui::Context, state: &mut DialogsState) {
    if !state.about_open {
        return;
    }
    let mut open = true;
    let window_id = egui::Id::new(("about-dialog", state.about_window));
    centered(egui::Window::new("About VidCraft").id(window_id), ctx)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.heading("VidCraft");
            ui.label("A video player written in Rust with egui and libmpv.");
            ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
            ui.label("Ported from PideoPlayer (Qt).");
        });
    if !open {
        state.about_open = false;
    }
}
