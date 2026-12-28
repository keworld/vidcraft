//! Equalizer panel (egui): draws controls and reports user actions.

use egui::{Align2, Color32, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};

use crate::app::eq::EqController;
use crate::eq::model::{band_frequencies, EqState, GAIN_STEP_DB, MAX_GAIN_DB, MIN_GAIN_DB, PRESETS};
use crate::player::Player;
use crate::playlist::Playlist;

#[derive(Debug, Clone, PartialEq)]
pub enum EqPanelAction {
    None,
    SetEnabled(bool),
    SetBandCount(usize),
    PreviewBand { index: usize, gain_db: f32 },
    CommitBand { index: usize, gain_db: f32 },
    ResetBand(usize),
    SetAutoPreamp(bool),
    SetPreamp(f32),
    Preset(String),
    Reset,
    Load,
    Save,
}

/// Draw the EQ window. Returns one action for this frame.
pub fn show(
    ctx: &egui::Context,
    open: &mut bool,
    eq: &EqController,
    playlist: &Playlist,
    player: &Player,
) -> EqPanelAction {
    let mut action = EqPanelAction::None;
    let state = eq.state().clone();
    egui::Window::new("Equalizer")
        .open(open)
        .default_pos([120.0, 120.0])
        .default_size([760.0, 420.0])
        .resizable(true)
        .collapsible(false)
        .show(ctx, |ui| {
            action = panel_ui(ui, &state, eq, playlist, player);
        });
    action
}

fn panel_ui(
    ui: &mut egui::Ui,
    state: &EqState,
    eq: &EqController,
    playlist: &Playlist,
    player: &Player,
) -> EqPanelAction {
    let mut action = EqPanelAction::None;
    let set = |a: EqPanelAction, action: &mut EqPanelAction| {
        if *action == EqPanelAction::None {
            *action = a;
        }
    };
    let available = eq.available(playlist, player);
    if let Some(reason) = eq.unavailable_reason(playlist, player) {
        ui.colored_label(Color32::from_rgb(220, 180, 80), reason);
    }
    if let Some(err) = eq.error() {
        ui.colored_label(Color32::from_rgb(255, 120, 120), err);
    }

    ui.horizontal(|ui| {
        let mut enabled = state.enabled;
        if ui.checkbox(&mut enabled, "Bật").changed() {
            set(EqPanelAction::SetEnabled(enabled), &mut action);
        }
        ui.separator();
        ui.label("Preset:");
        let preset_name = eq.preset_name().to_string();
        egui::ComboBox::from_id_salt("eq-preset")
            .selected_text(&preset_name)
            .show_ui(ui, |ui| {
                for (name, _) in PRESETS {
                    let selected = preset_name == *name;
                    if ui.selectable_label(selected, *name).clicked() {
                        set(EqPanelAction::Preset((*name).to_string()), &mut action);
                    }
                }
            });
        if ui.button("Load…").clicked() {
            set(EqPanelAction::Load, &mut action);
        }
        if ui.button("Save…").clicked() {
            set(EqPanelAction::Save, &mut action);
        }
    });

    ui.horizontal(|ui| {
        ui.label("Số band:");
        for count in [5usize, 10, 15, 31] {
            let selected = state.bands.len() == count;
            if ui.selectable_label(selected, count.to_string()).clicked() {
                set(EqPanelAction::SetBandCount(count), &mut action);
            }
        }
        ui.label("Khác:");
        let mut custom = state.bands.len() as i64;
        let drag = egui::DragValue::new(&mut custom).range(3..=31).speed(0.1);
        if ui.add(drag).changed() {
            set(EqPanelAction::SetBandCount(custom as usize), &mut action);
        }
    });

    ui.add_space(4.0);
    draw_response_graph(ui, state);

    ui.add_space(6.0);
    ui.add_enabled_ui(available, |ui| {
        let slider_action = draw_sliders(ui, state);
        set(slider_action, &mut action);
    });

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let mut auto = state.auto_preamp;
        if ui.checkbox(&mut auto, "Auto preamp").changed() {
            set(EqPanelAction::SetAutoPreamp(auto), &mut action);
        }
        let preamp = if state.auto_preamp {
            state.effective_preamp_db(48_000)
        } else {
            state.preamp_db
        };
        ui.add_enabled_ui(!state.auto_preamp, |ui| {
            let mut v = preamp;
            let resp = ui.add(egui::Slider::new(&mut v, -24.0..=12.0).text("Preamp (dB)"));
            if resp.changed() && !state.auto_preamp {
                set(EqPanelAction::SetPreamp(v), &mut action);
            }
        });
        if state.auto_preamp {
            ui.label(format!("({preamp:.1} dB)"));
        }
        if ui.button("Reset").clicked() {
            set(EqPanelAction::Reset, &mut action);
        }
    });

    action
}

fn draw_response_graph(ui: &mut egui::Ui, state: &EqState) {
    let desired = Vec2::new(ui.available_width().max(200.0), 140.0);
    let (rect, _resp) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, Color32::from_rgb(18, 20, 26));
    painter.rect_stroke(rect, 4.0, Stroke::new(1.0, Color32::from_gray(60)), StrokeKind::Outside);

    let left = rect.left() + 36.0;
    let right = rect.right() - 10.0;
    let top = rect.top() + 10.0;
    let bottom = rect.bottom() - 20.0;
    let plot = Rect::from_min_max(Pos2::new(left, top), Pos2::new(right, bottom));
    if plot.width() <= 10.0 || plot.height() <= 10.0 {
        return;
    }

    // Grid: dB lines and frequency markers.
    for db in [-12.0_f32, -6.0, 0.0, 6.0, 12.0] {
        let y = db_to_y(db, plot);
        let color = if (db - 0.0).abs() < 0.1 { Color32::from_gray(90) } else { Color32::from_gray(40) };
        painter.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], Stroke::new(1.0, color));
        painter.text(Pos2::new(rect.left() + 4.0, y - 7.0), Align2::LEFT_TOP, format!("{db:+.0}"), egui::FontId::proportional(10.0), Color32::from_gray(140));
    }
    for freq in [31.0_f32, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0] {
        let x = freq_to_x(freq, plot);
        painter.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())], Stroke::new(1.0, Color32::from_gray(35)));
        let label = if freq >= 1000.0 { format!("{}k", (freq / 1000.0) as i32) } else { format!("{}", freq as i32) };
        painter.text(Pos2::new(x, plot.bottom() + 2.0), Align2::CENTER_TOP, label, egui::FontId::proportional(9.0), Color32::from_gray(130));
    }

    // Response curve.
    let sample_rate = 48_000;
    let preamp = state.effective_preamp_db(sample_rate);
    let points = crate::eq::dsp::response_curve(state, preamp, sample_rate, 256);
    let mut pts: Vec<Pos2> = points
        .into_iter()
        .map(|(f, db)| Pos2::new(freq_to_x(f, plot), db_to_y(db, plot)))
        .collect();
    if pts.len() >= 2 {
        painter.add(egui::Shape::line(pts.clone(), Stroke::new(1.8, Color32::from_rgb(90, 200, 255))));
    }
    // Preamp line.
    let py = db_to_y(preamp, plot);
    painter.line_segment([Pos2::new(plot.left(), py), Pos2::new(plot.right(), py)], Stroke::new(1.0, Color32::from_rgb(255, 180, 80)));
    let _ = &mut pts;
}

fn freq_to_x(freq: f32, plot: Rect) -> f32 {
    let min = 20.0_f32.ln();
    let max = 20_000.0_f32.ln();
    let t = (freq.clamp(20.0, 20_000.0).ln() - min) / (max - min);
    plot.left() + t * plot.width()
}

fn db_to_y(db: f32, plot: Rect) -> f32 {
    let t = (db.clamp(MIN_GAIN_DB, MAX_GAIN_DB) - MIN_GAIN_DB) / (MAX_GAIN_DB - MIN_GAIN_DB);
    plot.bottom() - t * plot.height()
}

fn draw_sliders(ui: &mut egui::Ui, state: &EqState) -> EqPanelAction {
    let mut action = EqPanelAction::None;
    let freqs = band_frequencies(state.bands.len());
    egui::ScrollArea::horizontal().show(ui, |ui| {
        ui.horizontal(|ui| {
            // Preamp column (read-only visual indicator of manual/auto value) - skip, handled below.
            for (index, band) in state.bands.iter().enumerate() {
                ui.vertical(|ui| {
                    ui.set_min_width(34.0);
                    ui.label(RichText::new(format_db(band.gain_db)).small());
                    let mut value = band.gain_db;
                    let slider = egui::Slider::new(&mut value, MIN_GAIN_DB..=MAX_GAIN_DB)
                        .vertical()
                        .step_by(GAIN_STEP_DB as f64)
                        .show_value(false);
                    let resp = ui.add_sized([28.0, 180.0], slider);
                    let double_clicked = resp.double_clicked()
                        || (resp.hovered()
                            && ui.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary)));
                    if double_clicked {
                        action = EqPanelAction::ResetBand(index);
                    } else if resp.drag_stopped() {
                        action = EqPanelAction::CommitBand { index, gain_db: value };
                    } else if resp.changed() && resp.dragged() {
                        action = EqPanelAction::PreviewBand { index, gain_db: value };
                    } else if resp.changed() {
                        action = EqPanelAction::CommitBand { index, gain_db: value };
                    }
                    let label = freq_label(*freqs.get(index).unwrap_or(&band.freq_hz));
                    ui.label(RichText::new(label).small());
                });
            }
        });
    });
    action
}

fn format_db(v: f32) -> String {
    if v.abs() < 0.05 { "0".to_string() } else { format!("{v:+.1}") }
}

fn freq_label(freq: f32) -> String {
    if freq >= 1000.0 {
        let k = freq / 1000.0;
        if (k - k.round()).abs() < 0.05 { format!("{}k", k.round() as i32) } else { format!("{k:.1}k") }
    } else if (freq - freq.round()).abs() < 0.05 {
        format!("{}", freq.round() as i32)
    } else {
        format!("{freq:.1}")
    }
}

#[cfg(test)]
#[path = "../tests/ui/eq_panel.rs"]
mod tests;
