//! egui presentation for auto-update states. Pure rendering/decision layer:
//! all state transitions live in `crate::update`.

use crate::update::{self, should_show_dialog, State, Trigger};

use super::centered;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateAction {
    None,
    Update,
    InstallNow,
    RemindLater,
    SkipVersion,
    Retry,
    Dismiss,
    HideProgress,
}

const WINDOW_ID: &str = "vidcraft-update-dialog";

/// Draw the update dialog for the current state, if it should be visible.
pub fn show(
    ctx: &egui::Context,
    state: &State,
    trigger: Trigger,
    fullscreen: bool,
    progress_hidden: bool,
) -> UpdateAction {
    if !should_show_dialog(state, trigger, fullscreen) || (progress_hidden && is_downloading(state))
    {
        return UpdateAction::None;
    }
    let mut action = UpdateAction::None;
    let mut open = true;
    let window = centered(
        egui::Window::new("Cập nhật VidCraft").id(egui::Id::new(WINDOW_ID)),
        ctx,
    )
    .open(&mut open)
    .collapsible(false)
    .resizable(false)
    .default_width(420.0);
    window.show(ctx, |ui| match state {
        State::Idle => {}
        State::Checking(_) => {
            ui.label("Đang kiểm tra bản cập nhật...");
        }
        State::UpToDate => {
            ui.label(format!(
                "Bạn đang dùng bản mới nhất ({}).",
                update::current_version()
            ));
            if ui.button("OK").clicked() {
                action = UpdateAction::Dismiss;
            }
        }
        State::Available(release) => {
            ui.label(format!("Có bản mới: {}", release.manifest.version));
            let asset = vidcraft_update::Kind::detect()
                .and_then(|kind| release.manifest.asset(kind).ok())
                .or_else(|| release.manifest.first_asset());
            if let Some(asset) = asset {
                ui.label(format!(
                    "Dung lượng: {:.1} MB",
                    asset.size as f64 / (1024.0 * 1024.0)
                ));
            }
            if !release.manifest.notes.trim().is_empty() {
                ui.separator();
                ui.label("Ghi chú:");
                ui.label(release.manifest.notes.as_str());
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Cập nhật").clicked() {
                    action = UpdateAction::Update;
                }
                if ui.button("Để sau").clicked() {
                    action = UpdateAction::RemindLater;
                }
                if ui.button("Bỏ qua bản này").clicked() {
                    action = UpdateAction::SkipVersion;
                }
            });
        }
        State::Downloading(percent) => {
            ui.label("Đang tải bản cập nhật...");
            ui.add(egui::ProgressBar::new(f32::from(*percent) / 100.0).show_percentage());
            if ui.button("Ẩn").clicked() {
                action = UpdateAction::HideProgress;
            }
        }
        State::Ready(_) => {
            ui.label("Đã tải xong bản cập nhật.");
            ui.horizontal(|ui| {
                if ui.button("Cài ngay").clicked() {
                    action = UpdateAction::InstallNow;
                }
                if ui.button("Để sau").clicked() {
                    action = UpdateAction::RemindLater;
                }
            });
        }
        State::Installing => {
            ui.label("Đang cài đặt bản cập nhật...");
        }
        State::Failed(error) => {
            ui.colored_label(ui.visuals().error_fg_color, error.as_str());
            ui.horizontal(|ui| {
                if ui.button("Thử lại").clicked() {
                    action = UpdateAction::Retry;
                }
                if ui.button("Đóng").clicked() {
                    action = UpdateAction::Dismiss;
                }
            });
        }
    });
    if !open && action == UpdateAction::None {
        match state {
            State::Downloading(_) | State::Installing => action = UpdateAction::HideProgress,
            State::Checking(_) => action = UpdateAction::Dismiss,
            _ => action = UpdateAction::RemindLater,
        }
    }
    action
}

fn is_downloading(state: &State) -> bool {
    matches!(state, State::Downloading(_))
}
