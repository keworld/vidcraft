//! PhotoCraft-style icon system: SVG documents (Lucide stroke icons, 24x24
//! viewBox, stroke-width 2, round caps and joins) parsed once with `usvg`
//! and painted as egui vector shapes in the current theme colour.
//!
//! PhotoCraft draws the same documents through its framework icon catalog;
//! keeping the sources as SVG files makes the set easy to extend.

use std::collections::HashMap;
use std::sync::OnceLock;

use egui::{Color32, Pos2, Rect, Response, Sense, Shape, Stroke, Vec2};

use super::icon_data::ICONS;

/// One icon's flattened geometry in the 24x24 viewBox.
struct Geometry {
    polylines: Vec<Vec<Pos2>>,
    stroke_width: f32,
}

/// Parse every embedded icon once and keep the flattened geometry.
fn geometry(name: &str) -> Option<&'static Geometry> {
    static CACHE: OnceLock<HashMap<&'static str, Geometry>> = OnceLock::new();
    CACHE.get_or_init(build_cache).get(name)
}

fn build_cache() -> HashMap<&'static str, Geometry> {
    let mut cache = HashMap::new();
    for (name, svg) in ICONS {
        if let Some(geometry) = parse(svg) {
            cache.insert(*name, geometry);
        }
    }
    cache
}

fn parse(svg: &str) -> Option<Geometry> {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).ok()?;
    let mut polylines = Vec::new();
    let mut stroke_width = 2.0f32;
    walk(tree.root(), &mut polylines, &mut stroke_width);
    if polylines.is_empty() {
        return None;
    }
    Some(Geometry {
        polylines,
        stroke_width,
    })
}

fn walk(group: &usvg::Group, polylines: &mut Vec<Vec<Pos2>>, stroke_width: &mut f32) {
    for node in group.children() {
        match node {
            usvg::Node::Group(child) => walk(child, polylines, stroke_width),
            usvg::Node::Path(path) => {
                if let Some(stroke) = path.stroke() {
                    *stroke_width = stroke.width().get();
                }
                flatten(path.data(), polylines);
            }
            _ => {}
        }
    }
}

const CURVE_STEPS: usize = 12;

fn point(p: tiny_skia_path::Point) -> Pos2 {
    Pos2::new(p.x, p.y)
}

/// Flatten a path into polylines (curves are subdivided; closes repeat the
/// first point so the painted line joins).
fn flatten(path: &tiny_skia_path::Path, out: &mut Vec<Vec<Pos2>>) {
    use tiny_skia_path::PathSegment;

    let mut current: Vec<Pos2> = Vec::new();
    let mut cursor = Pos2::ZERO;
    let mut start = Pos2::ZERO;
    for segment in path.segments() {
        match segment {
            PathSegment::MoveTo(p) => {
                if current.len() > 1 {
                    out.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
                cursor = point(p);
                start = cursor;
                current.push(cursor);
            }
            PathSegment::LineTo(p) => {
                cursor = point(p);
                current.push(cursor);
            }
            PathSegment::QuadTo(ctrl, p) => {
                let from = cursor;
                let ctrl = point(ctrl);
                let to = point(p);
                for step in 1..=CURVE_STEPS {
                    let t = step as f32 / CURVE_STEPS as f32;
                    let u = 1.0 - t;
                    current.push(Pos2::new(
                        u * u * from.x + 2.0 * u * t * ctrl.x + t * t * to.x,
                        u * u * from.y + 2.0 * u * t * ctrl.y + t * t * to.y,
                    ));
                }
                cursor = to;
            }
            PathSegment::CubicTo(ctrl1, ctrl2, p) => {
                let from = cursor;
                let ctrl1 = point(ctrl1);
                let ctrl2 = point(ctrl2);
                let to = point(p);
                for step in 1..=CURVE_STEPS {
                    let t = step as f32 / CURVE_STEPS as f32;
                    let u = 1.0 - t;
                    current.push(Pos2::new(
                        u * u * u * from.x
                            + 3.0 * u * u * t * ctrl1.x
                            + 3.0 * u * t * t * ctrl2.x
                            + t * t * t * to.x,
                        u * u * u * from.y
                            + 3.0 * u * u * t * ctrl1.y
                            + 3.0 * u * t * t * ctrl2.y
                            + t * t * t * to.y,
                    ));
                }
                cursor = to;
            }
            PathSegment::Close => {
                if current.len() > 1 {
                    current.push(start);
                    out.push(std::mem::take(&mut current));
                }
                cursor = start;
            }
        }
    }
    if current.len() > 1 {
        out.push(current);
    }
}

/// Draw `name` inside `rect`, scaled to fit and stroked with `color`.
pub fn draw_icon(ui: &egui::Ui, name: &str, rect: Rect, color: Color32) {
    let Some(geometry) = geometry(name) else {
        return;
    };
    let scale = rect.width().min(rect.height()) / 24.0;
    let origin = rect.center() - Vec2::splat(12.0 * scale);
    let stroke = Stroke::new((geometry.stroke_width * scale).max(0.75), color);
    let painter = ui.painter();
    for polyline in &geometry.polylines {
        let points: Vec<Pos2> = polyline
            .iter()
            .map(|p| origin + p.to_vec2() * scale)
            .collect();
        painter.add(Shape::line(points, stroke));
    }
}

/// A flat icon button (hover highlight, no frame) with an optional tooltip.
/// `active` paints the icon in the selection colour (toggled actions).
pub fn icon_button(
    ui: &mut egui::Ui,
    name: &str,
    size: f32,
    tooltip: &str,
    active: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let visuals = ui.style().interact(&response);
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
    }
    let color = if active {
        ui.visuals().selection.bg_fill
    } else if ui.is_enabled() {
        visuals.fg_stroke.color
    } else {
        ui.visuals().widgets.noninteractive.fg_stroke.color
    };
    draw_icon(ui, name, rect.shrink(size * 0.18), color);
    if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

/// Icon button with a painted background, for floating overlays (the
/// collapsed playlist toggle): the background is always visible and hover
/// adds the usual highlight. The icon stays opaque on top.
pub fn floating_icon_button(
    ui: &mut egui::Ui,
    name: &str,
    size: f32,
    tooltip: &str,
    background: Color32,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let visuals = ui.style().interact(&response);
    ui.painter()
        .rect_filled(rect, visuals.corner_radius, background);
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
    }
    draw_icon(ui, name, rect.shrink(size * 0.18), visuals.fg_stroke.color);
    response.on_hover_text(tooltip)
}

/// The icon that stands for a transport/toolbar action.
pub fn action_icon(id: &str, playing: bool, muted: bool) -> &'static str {
    match id {
        "playback.previous" => "skip-back",
        "playback.playPause" => {
            if playing {
                "pause"
            } else {
                "play"
            }
        }
        "playback.next" => "skip-forward",
        "playback.stop" => "square",
        "playback.seekMinus10" => "rotate-ccw",
        "playback.seekPlus10" => "rotate-cw",
        "playback.repeatOne" => "repeat-1",
        "playback.repeatOff" | "playback.repeatAll" => "repeat",
        "playback.shuffle" => "shuffle",
        "audio.mute" => {
            if muted {
                "volume-x"
            } else {
                "volume-2"
            }
        }
        "audio.volumeUp" => "volume-2",
        "audio.volumeDown" => "volume-1",
        "video.fullscreen" => "maximize",
        "file.openFile" => "folder-open",
        "file.openFolder" => "folder-open",
        "file.openUrl" => "link",
        "file.openRecent" => "clock",
        "file.savePlaylist" => "save",
        "file.exit" | "file.close" => "x",
        "video.zoomFit" => "grid-2x2",
        "video.zoomIn" => "plus",
        "video.zoomOut" => "minus",
        "video.aspectAuto" | "video.aspect16x9" | "video.aspect4x3" => "rectangle-horizontal",
        "video.rotate0" | "video.rotate90" => "rotate-cw",
        "video.panscan" => "scan",
        "view.menuBar" => "panel-top",
        "view.showToolbars" => "panel-top",
        "view.statusBar" => "panel-bottom",
        "view.playlist" => "list",
        "view.minimalMode" => "minimize",
        "playlist.show" => "list",
        "playlist.add" => "plus",
        "playlist.remove" => "trash",
        "playlist.clear" => "x",
        "playlist.sort" => "arrow-up-down",
        "tools.customizeToolbar" => "grid-2x2",
        "tools.preferences" => "settings",
        "help.shortcuts" => "keyboard",
        "help.about" => "info",
        _ => "ellipsis",
    }
}

/// Small VidCraft brand icon (rounded tile + play triangle) before the title.
pub fn draw_app_icon(ui: &mut egui::Ui, rect: Rect) {
    let painter = ui.painter();
    painter.rect_filled(rect.shrink(1.0), 4.0, Color32::from_rgb(60, 120, 220));
    let center = rect.center();
    painter.add(Shape::convex_polygon(
        [
            center + Vec2::new(-3.5, -5.0),
            center + Vec2::new(-3.5, 5.0),
            center + Vec2::new(5.0, 0.0),
        ]
        .into(),
        Color32::WHITE,
        Stroke::NONE,
    ));
}

/// Print the embedded icon names (PV_DEBUG_ICONS), mirroring the source's
/// icon-theme diagnostics.
pub fn debug_print() {
    eprintln!("Icon set: {} embedded Lucide icons", ICONS.len());
    for (name, _) in ICONS {
        eprintln!("Icon {name}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::ACTIONS;

    #[test]
    fn every_embedded_icon_parses() {
        for (name, _) in ICONS {
            let geometry = geometry(name).unwrap_or_else(|| panic!("{name} did not parse"));
            assert!(!geometry.polylines.is_empty(), "{name} has no paths");
            assert!(geometry.stroke_width > 0.0, "{name} has no stroke width");
        }
    }

    #[test]
    fn every_action_has_an_icon() {
        for action in ACTIONS {
            let name = action_icon(action.id, true, true);
            assert!(geometry(name).is_some(), "{}: {name}", action.id);
        }
    }

    #[test]
    fn repeat_one_has_its_own_icon() {
        assert_eq!(action_icon("playback.repeatOne", false, false), "repeat-1");
        assert_eq!(action_icon("playback.repeatAll", false, false), "repeat");
    }

    #[test]
    fn play_pause_swaps_icon() {
        assert_eq!(action_icon("playback.playPause", false, false), "play");
        assert_eq!(action_icon("playback.playPause", true, false), "pause");
        assert_eq!(action_icon("audio.mute", false, false), "volume-2");
        assert_eq!(action_icon("audio.mute", false, true), "volume-x");
    }

    /// Performance probe (Phase 10): 1000 icon draws per frame.
    /// Run: cargo test --release icon_draw_benchmark -- --ignored --nocapture
    #[test]
    #[ignore = "performance benchmark"]
    fn icon_draw_benchmark() {
        use std::time::Instant;
        let ctx = egui::Context::default();
        let mut times = Vec::new();
        for frame in 0..12 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                ..Default::default()
            };
            let start = Instant::now();
            let mut output = ctx.run_ui(input, |ui| {
                for index in 0..1000 {
                    let x = (index % 40) as f32 * 18.0;
                    let y = (index / 40) as f32 * 18.0;
                    draw_icon(
                        ui,
                        "play",
                        Rect::from_min_size(Pos2::new(x, y), Vec2::splat(16.0)),
                        Color32::WHITE,
                    );
                }
            });
            output.textures_delta.clear();
            if frame >= 2 {
                times.push(start.elapsed().as_secs_f64() * 1000.0);
            }
        }
        let mut sorted = times;
        sorted.sort_by(|a, b| a.total_cmp(b));
        println!(
            "1000 icon draws: p50={:.2} ms p95={:.2} ms max={:.2} ms",
            crate::perf::percentile(&sorted, 0.5),
            crate::perf::percentile(&sorted, 0.95),
            sorted.last().copied().unwrap_or(0.0)
        );
    }
}
