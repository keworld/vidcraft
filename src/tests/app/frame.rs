//! Tests for `src/app/frame.rs`.
use super::*;

#[test]
fn effects_apply_once_on_a_multi_pass_frame() {
    let ctx = egui::Context::default();
    let applied = std::cell::Cell::new(0);
    let mut passes = 0;
    let mut output = ctx.run_ui(egui::RawInput::default(), |ctx| {
        passes += 1;
        if passes == 1 {
            // Force egui to discard this pass and run the frame again.
            ctx.request_discard("test multi-pass");
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            apply_once(ui.ctx(), || applied.set(applied.get() + 1));
        });
    });
    // Nothing consumes the painted textures in a headless test.
    output.textures_delta.clear();
    assert_eq!(passes, 2, "the frame must have run twice");
    assert_eq!(applied.get(), 1, "effects apply on the final pass only");
}
