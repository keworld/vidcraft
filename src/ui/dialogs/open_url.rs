//! Open URL dialog.

use super::{centered, DialogOutcome, DialogsState};

pub(super) fn show_open_url(
    ctx: &egui::Context,
    state: &mut DialogsState,
    outcome: &mut DialogOutcome,
) {
    if !state.open_url_open {
        return;
    }
    let mut open = true;
    let mut submit = false;
    let window_id = egui::Id::new(("open-url-dialog", state.open_url_window));
    centered(egui::Window::new("Open URL").id(window_id), ctx)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.label("Media or YouTube URL:");
            ui.add(
                egui::TextEdit::singleline(&mut state.open_url_text)
                    .desired_width(360.0)
                    .hint_text("https://..."),
            );
            if let Some(error) = &state.open_url_error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.horizontal(|ui| {
                if ui.button("Open").clicked() {
                    submit = true;
                }
                if ui.button("Cancel").clicked() {
                    state.open_url_open = false;
                }
            });
        });
    if submit {
        let url = state.open_url_text.trim().to_string();
        if url.is_empty() {
            state.open_url_error = Some("Enter a URL.".to_string());
        } else {
            outcome.open_url = Some(url);
            state.open_url_open = false;
            state.open_url_text.clear();
            state.open_url_error = None;
        }
    }
    if !open {
        state.open_url_open = false;
    }
}
