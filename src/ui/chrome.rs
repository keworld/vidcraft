//! egui menu bar built from action metadata (no feature names in UI code).
//!
//! The bar and its popups are styled like PhotoCraft's: flat top-level
//! buttons, rows with a check/radio column, the shortcut right-aligned,
//! submenu chevrons, separators between groups, hover-to-switch between
//! open menus and keyboard navigation (all provided by egui's menu stack).

use egui::containers::menu::{MenuBar, MenuButton, SubMenu};
use egui::{FontId, Rect, Sense, Vec2};

use crate::actions::{self, Action, CheckableState};
use crate::ui::icons;

/// One menu row's height.
const ROW_HEIGHT: f32 = 22.0;
/// Width of one menu row (the popup sizes to it).
const ROW_WIDTH: f32 = 236.0;
/// Left padding of a row.
const PAD: f32 = 8.0;
/// Width reserved for the check/radio column.
const INDICATOR: f32 = 14.0;

/// PhotoCraft-style top-level menu order. Menus present in the action table
/// but not listed here follow in sorted order.
pub const TOP_MENUS: &[&str] = &[
    "File", "Play", "Video", "Audio", "Subtitle", "Playlist", "View", "Tools", "Help",
];

/// Mnemonic letters of the top-level menus: Alt+letter opens the menu.
const MNEMONICS: &[(&str, egui::Key)] = &[
    ("File", egui::Key::F),
    ("Play", egui::Key::P),
    ("Video", egui::Key::V),
    ("Audio", egui::Key::A),
    ("Playlist", egui::Key::L),
    ("View", egui::Key::W),
    ("Tools", egui::Key::T),
    ("Help", egui::Key::H),
];

fn mnemonic(menu: &str) -> Option<egui::Key> {
    MNEMONICS
        .iter()
        .find(|(name, _)| *name == menu)
        .map(|(_, key)| *key)
}

pub fn top_level_menus() -> Vec<&'static str> {
    let mut menus: Vec<&'static str> = TOP_MENUS
        .iter()
        .copied()
        .filter(|menu| actions::ACTIONS.iter().any(|a| a.menu_path.split('/').next() == Some(*menu)))
        .collect();
    let mut extra: Vec<&'static str> = Vec::new();
    for menu in actions::ACTIONS
        .iter()
        .map(|action| action.menu_path.split('/').next().unwrap_or(""))
        .filter(|menu| !menu.is_empty())
    {
        if !menus.contains(&menu) && !extra.contains(&menu) {
            extra.push(menu);
        }
    }
    menus.extend(extra);
    menus
}

/// Menu bar style for the top-level buttons: flat until hovered, with
/// PhotoCraft's compact padding.
fn bar_style(style: &mut egui::Style) {
    style.spacing.button_padding = Vec2::new(7.0, 2.0);
    style.spacing.item_spacing.x = 2.0;
    style.visuals.widgets.active.bg_stroke = egui::Stroke::NONE;
    style.visuals.widgets.open.bg_stroke = egui::Stroke::NONE;
    style.visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
    style.visuals.widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
    style.visuals.widgets.inactive.bg_stroke = egui::Stroke::NONE;
}

fn menu_style(style: &mut egui::Style) {
    style.spacing.item_spacing.y = 1.0;
    style.spacing.button_padding = Vec2::new(6.0, 2.0);
    style.visuals.widgets.active.bg_stroke = egui::Stroke::NONE;
    style.visuals.widgets.open.bg_stroke = egui::Stroke::NONE;
    style.visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
    style.visuals.widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
    style.visuals.widgets.inactive.bg_stroke = egui::Stroke::NONE;
}

/// How many leading menus fit in `available`, keeping room for the overflow
/// button when some menus are left out.
///
/// Widths are the measured button widths from the previous frame; an unknown
/// width (0) counts as fitting, so the very first frame draws everything and
/// the next frame corrects.
fn menus_that_fit(widths: &[f32], available: f32, spacing: f32, overflow_width: f32) -> usize {
    let width = |index: usize| widths.get(index).copied().unwrap_or(0.0);
    let all: f32 = (0..widths.len()).map(|index| width(index) + spacing).sum();
    if all <= available {
        return widths.len();
    }
    let mut used = overflow_width + spacing;
    let mut fit = 0;
    for index in 0..widths.len() {
        if used + width(index) + spacing > available {
            break;
        }
        used += width(index) + spacing;
        fit += 1;
    }
    fit
}

/// Add the menu entries directly into the current (horizontal) Ui, so they
/// can live inside the self-drawn title bar. Returns the rects of the
/// top-level buttons so the title-bar drag logic can ignore them.
///
/// `widths` caches the measured button widths (index = menu position, one
/// extra slot for the overflow button): menus that do not fit go into a "»"
/// overflow menu instead of being cut off by the caption buttons.
pub fn menu_bar_inline(
    state: &mut CheckableState,
    ui: &mut egui::Ui,
    settings: &mut crate::settings::Settings,
    widths: &mut Vec<f32>,
) -> Vec<egui::Rect> {
    let menus = top_level_menus();
    widths.resize(menus.len() + 1, 0.0);
    let spacing = 2.0;
    let overflow_width = ui.spacing().interact_size.x.max(widths[menus.len()]);
    let fit = menus_that_fit(&widths[..menus.len()], ui.available_width(), spacing, overflow_width);

    let mut rects = Vec::new();
    MenuBar::new().style(bar_style).ui(ui, |ui| {
        for (index, menu) in menus.iter().enumerate().take(fit) {
            let (response, _) =
                MenuButton::new(*menu).ui(ui, |ui| menu_contents(menu, state, settings, ui));
            widths[index] = response.rect.width();
            let popup_id = egui::Popup::default_response_id(&response);
            // PhotoCraft behaviour: while a menu is open, hovering another
            // title switches to it; Alt+letter opens one like a click.
            let any_open = egui::Popup::is_any_open(ui.ctx());
            let this_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
            let mnemonic_pressed = mnemonic(menu)
                .is_some_and(|key| ui.input(|i| i.modifiers.alt && i.key_pressed(key)));
            if mnemonic_pressed || (any_open && !this_open && response.hovered()) {
                egui::Popup::open_id(ui.ctx(), popup_id);
            }
            rects.push(response.rect);
        }
        if fit < menus.len() {
            // The menus that do not fit stay reachable as submenus.
            let (response, _) = MenuButton::new("»").ui(ui, |ui| {
                for menu in &menus[fit..] {
                    submenu_row(ui, menu, |ui| menu_contents(menu, state, settings, ui));
                }
            });
            widths[menus.len()] = response.rect.width();
            rects.push(response.rect);
        }
    });
    rects
}

/// Standalone horizontal menu bar (kept for non-titlebar contexts).
pub fn menu_bar(
    state: &mut CheckableState,
    ui: &mut egui::Ui,
    settings: &mut crate::settings::Settings,
) {
    ui.horizontal(|ui| {
        menu_bar_inline(state, ui, settings, &mut Vec::new());
    });
}

/// One top-level menu's rows: actions in metadata order, grouped by
/// `group` with separators, one row per submenu.
fn menu_contents(
    menu: &str,
    state: &mut CheckableState,
    settings: &mut crate::settings::Settings,
    ui: &mut egui::Ui,
) {
    ui.set_min_width(ROW_WIDTH);
    ui.spacing_mut().item_spacing.y = 1.0;
    let mut emitted_submenus: Vec<&str> = Vec::new();
    let mut last_group: Option<i32> = None;
    for action in actions::menu_actions(menu) {
        // Open Recent is a dynamic submenu rendered after the static rows.
        if menu == "File" && action.id == "file.openRecent" {
            continue;
        }
        match action.menu_path.split_once('/') {
            Some((_, submenu)) => {
                if emitted_submenus.contains(&submenu) {
                    continue;
                }
                emitted_submenus.push(submenu);
                if last_group.is_some_and(|group| group != action.group) {
                    ui.separator();
                }
                last_group = Some(action.group);
                submenu_row(ui, submenu, |ui| {
                    for sub_action in actions::menu_actions(menu)
                        .into_iter()
                        .filter(|a| a.menu_path.split_once('/') == Some((menu, submenu)))
                    {
                        action_row(ui, sub_action, state, settings);
                    }
                });
            }
            None => {
                if last_group.is_some_and(|group| group != action.group) {
                    ui.separator();
                }
                last_group = Some(action.group);
                action_row(ui, action, state, settings);
            }
        }
    }
    if menu == "View" {
        ui.separator();
        submenu_row(ui, "Appearance", |ui| {
            crate::ui::appearance::appearance_rows(ui, settings);
        });
    }
    if menu == "File" {
        ui.separator();
        open_recent_submenu(ui, state, settings);
    }
    if menu == "Subtitle" {
        ui.separator();
        submenu_row(ui, "Track", |ui| {
            if row(ui, "Off", None, Some(state.subtitle_sid.is_none()), true).clicked() {
                state.push_command("subtitle.off");
                ui.close();
            }
            if state.subtitle_tracks.is_empty() {
                ui.label(
                    egui::RichText::new("No subtitle tracks")
                        .color(ui.visuals().weak_text_color()),
                );
            }
            let tracks = state.subtitle_tracks.clone();
            for (id, label) in tracks {
                if row(ui, &label, None, Some(state.subtitle_sid == Some(id)), true).clicked() {
                    state.push_command(format!("subtitle.sid:{id}"));
                    ui.close();
                }
            }
        });
        submenu_row(ui, "Encoding", |ui| {
            for (id, label) in crate::subtitle::ENCODINGS {
                if row(ui, label, None, Some(state.subtitle_encoding == *id), true).clicked() {
                    state.push_command(format!("subtitle.encoding:{id}"));
                    ui.close();
                }
            }
        });
        ui.separator();
        ui.label(
            egui::RichText::new(format!("Delay: {:+} ms", state.subtitle_delay_ms))
                .small()
                .color(ui.visuals().weak_text_color()),
        );
    }
}

/// File > Open Recent: the remembered files plus Clear Recent.
fn open_recent_submenu(
    ui: &mut egui::Ui,
    state: &mut CheckableState,
    settings: &mut crate::settings::Settings,
) {
    use crate::library::recent_files::{RecentFiles, SETTINGS_KEY};
    let recent = RecentFiles::from_setting(settings.get(SETTINGS_KEY).unwrap_or(""));
    submenu_row(ui, "Open Recent", |ui| {
        if recent.is_empty() {
            ui.label(
                egui::RichText::new("No recent files")
                    .color(ui.visuals().weak_text_color()),
            );
        }
        for path in recent.paths() {
            // The row truncates long names; the tooltip has the full path.
            let response = row(ui, &RecentFiles::display_name(path), None, None, false)
                .on_hover_text(path);
            if response.clicked() {
                state.push_command(format!("open:{path}"));
                ui.close();
            }
        }
        ui.separator();
        if row(ui, "Clear Recent", None, None, false).clicked() {
            state.push_command("recent.clear");
            ui.close();
        }
    });
}

/// A checkable or command menu row for one action.
///
/// The shortcut shown is the effective one (user override, else the metadata
/// default), read from the settings every frame - reassigning a shortcut in
/// the editor updates the menus immediately.
fn action_row(
    ui: &mut egui::Ui,
    action: &Action,
    state: &mut CheckableState,
    settings: &crate::settings::Settings,
) {
    let checked = state.get(action.id);
    let radio = is_radio(action.id);
    let spec = crate::keymap::effective_spec(settings, action);
    // A spec may list several bindings ("F;F11;Alt+Return"): show the first.
    let shortcut = (!spec.is_empty()).then(|| spec.split(';').next().unwrap_or(spec));
    let response = row(ui, action.label, shortcut, checked, radio);
    if response.clicked() {
        match checked {
            Some(checked) => actions::dispatch(action.id, state, !checked),
            None => actions::dispatch(action.id, state, true),
        }
        ui.close();
    }
}

/// Radio-style checkables (exclusive groups).
fn is_radio(id: &str) -> bool {
    matches!(
        id,
        "playback.repeatOff" | "playback.repeatOne" | "playback.repeatAll"
    )
}

/// A row that opens a submenu on hover/click.
fn submenu_row(
    ui: &mut egui::Ui,
    label: &str,
    contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let response = row(ui, label, None, None, false);
    icons::draw_icon(
        ui,
        "chevron-right",
        Rect::from_center_size(
            response.rect.right_center() - Vec2::new(PAD + 5.0, 0.0),
            Vec2::splat(11.0),
        ),
        ui.visuals().widgets.noninteractive.fg_stroke.color,
    );
    // The submenu open state lives in the menu root's MenuState and is reset
    // unless the root is marked as shown every frame. Menu-bar popups do this
    // themselves; a context menu drawn in a plain Area does not, which made
    // its submenus close immediately.
    let menu_root = egui::containers::menu::find_menu_root(ui);
    egui::containers::menu::MenuState::mark_shown(ui.ctx(), menu_root.id);
    SubMenu::new().show(ui, &response, |ui| {
        ui.set_min_width(ROW_WIDTH);
        ui.spacing_mut().item_spacing.y = 1.0;
        contents(ui);
    });
    response
}

/// One flat menu row: hover highlight, indicator column, label and the
/// shortcut right-aligned. Returns the row's response.
fn row(
    ui: &mut egui::Ui,
    label: &str,
    shortcut: Option<&str>,
    checked: Option<bool>,
    radio: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ROW_WIDTH, ROW_HEIGHT), Sense::click());
    let visuals = ui.style().interact(&response);
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
    }
    let color = visuals.fg_stroke.color;
    let indicator = Rect::from_center_size(
        rect.left_center() + Vec2::new(PAD + INDICATOR / 2.0, 0.0),
        Vec2::splat(12.0),
    );
    if radio {
        icons::draw_icon(ui, "circle", indicator, color);
        if checked == Some(true) {
            ui.painter().circle_filled(indicator.center(), 2.5, color);
        }
    } else if checked == Some(true) {
        icons::draw_icon(ui, "check", indicator, color);
    }
    // Shortcut first: it is right-aligned and the label must not run under
    // it. Long labels (recent file names) are truncated with an ellipsis
    // instead of painting outside the menu background.
    let shortcut_color = ui.visuals().widgets.noninteractive.fg_stroke.color;
    let shortcut_galley = shortcut.map(|text| {
        ui.ctx().fonts_mut(|fonts| {
            fonts.layout_no_wrap(text.to_owned(), FontId::monospace(11.0), shortcut_color)
        })
    });
    let left = rect.left_center() + Vec2::new(PAD + INDICATOR + 6.0, 0.0);
    let right_reserve = PAD
        + shortcut_galley
            .as_ref()
            .map_or(0.0, |galley| galley.size().x + 8.0);
    let mut job = egui::text::LayoutJob::single_section(
        label.to_owned(),
        egui::TextFormat {
            font_id: FontId::proportional(12.5),
            color,
            ..Default::default()
        },
    );
    job.wrap.max_width = (rect.right() - right_reserve - left.x).max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let label_galley = ui.ctx().fonts_mut(|fonts| fonts.layout_job(job));
    ui.painter().galley(
        left - Vec2::new(0.0, label_galley.size().y / 2.0),
        label_galley,
        color,
    );
    if let Some(galley) = shortcut_galley {
        // Right-aligned: the galley's top-left anchor is its width left of
        // the row's right padding.
        let pos = rect.right_center()
            - Vec2::new(PAD + galley.size().x, galley.size().y / 2.0);
        ui.painter().galley(pos, galley, shortcut_color);
    }
    response
}

/// One row of a context menu (same look as the menu bar rows).
pub fn context_row(
    ui: &mut egui::Ui,
    label: &str,
    checked: Option<bool>,
    radio: bool,
) -> egui::Response {
    row(ui, label, None, checked, radio)
}

/// A submenu row for context menus.
pub fn context_submenu(
    ui: &mut egui::Ui,
    label: &str,
    contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    submenu_row(ui, label, contents)
}

/// A radio row for the Appearance menu (theme/mode choices).
pub fn radio_row(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    row(ui, label, None, Some(selected), true)
}

/// A dim section heading inside a menu.
pub fn menu_heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(2.0);
    ui.label(
        egui::RichText::new(text)
            .font(FontId::proportional(10.5))
            .color(ui.visuals().widgets.noninteractive.fg_stroke.color),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overflow_reserves_room_before_dropping_menus() {
        // Every menu fits: no overflow.
        assert_eq!(menus_that_fit(&[40.0, 50.0, 60.0], 500.0, 2.0, 40.0), 3);
        // Unknown widths (first frame) fit everything: the bar draws once,
        // then corrects with the measured widths.
        assert_eq!(menus_that_fit(&[0.0, 0.0, 0.0], 10.0, 2.0, 40.0), 3);
        // 40+2 + 50+2 + 60+2 = 156 > 120: fit while keeping the overflow
        // (40+2) room.
        assert_eq!(menus_that_fit(&[40.0, 50.0, 60.0], 120.0, 2.0, 40.0), 1);
        // Exactly the overflow button: nothing else fits, the overflow stays.
        assert_eq!(menus_that_fit(&[40.0, 50.0], 30.0, 2.0, 40.0), 0);
        // Available for all but the last: 40+2+50+2 = 94 <= 96.
        assert_eq!(menus_that_fit(&[40.0, 50.0], 96.0, 2.0, 40.0), 2);
    }

    #[test]
    fn top_menus_come_from_metadata() {
        let menus = top_level_menus();
        assert_eq!(&menus[..TOP_MENUS.len()], TOP_MENUS);
        assert!(menus.contains(&"File"));
        assert!(menus.contains(&"Help"));
    }

    #[test]
    fn a_long_menu_label_is_truncated_inside_its_row() {
        let ctx = egui::Context::default();
        let long = "a-very-long-video-file-name-that-would-overflow-the-menu-background.mkv";
        let mut row_rect = egui::Rect::NOTHING;
        let mut output = None;
        // The first pass of a new area is egui's sizing pass.
        for _ in 0..2 {
            let mut frame_output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 600.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    egui::Area::new(egui::Id::new("row-test"))
                        .fixed_pos(egui::pos2(100.0, 100.0))
                        .show(ui.ctx(), |ui| {
                            egui::Frame::menu(ui.style()).show(ui, |ui| {
                                row_rect = row(ui, long, Some("Ctrl+O"), None, false).rect;
                            });
                        });
                },
            );
            frame_output.textures_delta.clear();
            output = Some(frame_output);
        }
        let mut output = output.unwrap();
        let texts: Vec<egui::epaint::TextShape> = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.clone()),
                _ => None,
            })
            .collect();
        output.textures_delta.clear();
        assert!(texts.len() >= 2, "text shapes = {}", texts.len());
        for text in &texts {
            let right = text.pos.x + text.galley.size().x;
            assert!(
                right <= row_rect.right() + 0.5,
                "text {:?} ends at {right}, row ends at {}",
                text.galley.text(),
                row_rect.right()
            );
        }
        // The galley keeps the source text; `elided` says it was trimmed with
        // the overflow character.
        let label = texts
            .iter()
            .find(|text| text.galley.text() == long)
            .expect("label shape");
        assert!(label.galley.elided, "long label must be elided");
    }

    #[test]
    fn repeat_group_is_radio() {
        assert!(is_radio("playback.repeatOff"));
        assert!(!is_radio("playback.shuffle"));
    }

    /// Run one frame of a context-menu-like Area with one submenu row.
    fn run_submenu_frame(
        ctx: &egui::Context,
        pointer: egui::Pos2,
        row: &mut egui::Rect,
        popup: &mut egui::Rect,
        shown: &mut i32,
    ) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            events: vec![egui::Event::PointerMoved(pointer)],
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            egui::Area::new(egui::Id::new("context-menu-test"))
                .fixed_pos(egui::pos2(100.0, 100.0))
                .show(ui.ctx(), |ui| {
                    egui::Frame::menu(ui.style()).show(ui, |ui| {
                        *row = context_submenu(ui, "Placement", |ui| {
                            *shown += 1;
                            *popup = ui.max_rect();
                        })
                        .rect;
                    });
                });
        });
        output.textures_delta.clear();
    }

    #[test]
    fn context_submenu_stays_open_when_the_pointer_moves_into_it() {
        let ctx = egui::Context::default();
        let mut row = egui::Rect::NOTHING;
        let mut popup = egui::Rect::NOTHING;
        let mut shown = 0;
        run_submenu_frame(&ctx, egui::pos2(10.0, 10.0), &mut row, &mut popup, &mut shown);
        assert!(row.width() > 0.0);
        run_submenu_frame(&ctx, row.center(), &mut row, &mut popup, &mut shown);
        assert!(popup.width() > 0.0);
        let before = shown;
        // Move into the popup and stay there for two frames: the submenu must
        // keep being shown (it used to reset after one frame).
        run_submenu_frame(&ctx, popup.center(), &mut row, &mut popup, &mut shown);
        run_submenu_frame(&ctx, popup.center(), &mut row, &mut popup, &mut shown);
        assert!(
            shown >= before + 2,
            "submenu closed immediately: shown={shown} before={before}"
        );
    }
}
