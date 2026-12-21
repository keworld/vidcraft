//! Tests for `src/ui/chrome`.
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
    run_submenu_frame(
        &ctx,
        egui::pos2(10.0, 10.0),
        &mut row,
        &mut popup,
        &mut shown,
    );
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
