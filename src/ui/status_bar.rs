//! Notification channel rendering (port of the Qt status bar).

use egui;

use crate::notify::{NotificationCenter, Severity};

fn style(severity: Severity) -> (egui::Color32, &'static str) {
    match severity {
        Severity::Info => (egui::Color32::from_rgb(120, 200, 255), "Info"),
        Severity::Warning => (egui::Color32::YELLOW, "Warning"),
        Severity::Error => (egui::Color32::RED, "Error"),
    }
}

pub fn status_bar(center: &NotificationCenter, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        for message in center.active() {
            let (color, prefix) = style(message.severity);
            ui.colored_label(color, format!("{prefix}: {}", message.message));
        }
    });
}
