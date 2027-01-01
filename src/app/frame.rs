//! Per-frame orchestration: input normalization, subsystem updates, panel
//! order and deferred work. Kept out of the composition root so `app/mod.rs`
//! stays the assembly, not the frame loop.
//!
//! One frame runs in phases: [`begin_frame`], [`update_subsystems`],
//! [`draw_window_bars`], [`FrameSnapshot::read`], [`draw_chrome`],
//! [`draw_video`], [`draw_overlay_panel`], [`apply_video_input`],
//! [`draw_menus`] and [`deferred_work`]. The snapshot is everything the draw
//! phase reads, captured once; drawing never re-reads the engine.

use super::*;
use crate::settings::keys;

/// Everything the draw phase reads, captured once per frame.
struct FrameSnapshot {
    now: Instant,
    facts: InputFacts,
    /// Exact video picture geometry: one mpv read per frame.
    picture: Option<crate::player::VideoPicture>,
    /// `controls/overlayOpacity` resolved once for every panel.
    panel_opacity: f32,
    /// Horizontal space contract, computed once after the window bars.
    layout: crate::ui::layout::LayoutPlan,
    /// Settings the draw phase needs, resolved once.
    settings: FrameSettings,
}

/// Settings values read on every frame by the draw phase.
#[derive(Clone, Copy)]
struct FrameSettings {
    autohide: bool,
    hide_timeout: Duration,
    advanced_visible: bool,
    storyboard_enabled: bool,
    playlist_filmstrip: bool,
    seek: crate::ui::seek_bar::SeekBarConfig,
}

impl FrameSettings {
    fn read(app: &VidCraftApp) -> Self {
        Self {
            autohide: app.settings.bool_setting(keys::CONTROLS_AUTOHIDE),
            hide_timeout: Duration::from_millis(
                app.settings.int_setting(keys::CONTROLS_HIDE_TIMEOUT_MS).max(0) as u64,
            ),
            advanced_visible: app.settings.bool_setting(keys::CONTROLS_ADVANCED_VISIBLE),
            storyboard_enabled: app.settings.bool_setting(keys::STORYBOARD_ENABLED),
            playlist_filmstrip: app.settings.bool_setting(keys::PLAYLIST_FILMSTRIP),
            seek: app.seek.seek_config(&app.settings),
        }
    }
}

impl FrameSnapshot {
    fn read(app: &VidCraftApp, ui: &mut egui::Ui, now: Instant, facts: InputFacts) -> Self {
        Self {
            now,
            facts,
            picture: app.player.video_picture(),
            panel_opacity: app.settings.f64_setting(keys::CONTROLS_OVERLAY_OPACITY) as f32,
            layout: compute_layout(app, ui),
            settings: FrameSettings::read(app),
        }
    }
}

/// Layout decided before the video surface is drawn.
struct ChromeLayout {
    minimal: bool,
    mode: PlacementMode,
    hidden: bool,
    panel_background: egui::Color32,
    control_rect: egui::Rect,
    panels_time: Duration,
}

/// Video surface plus the pointer input captured from it.
struct VideoFrame {
    rect: egui::Rect,
    input: video::VideoInput,
}

/// One UI frame of the application.
pub(crate) fn frame(app: &mut VidCraftApp, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
    let now = Instant::now();
    let facts = begin_frame(app, ui, now);
    let events_time = update_subsystems(app, ui, now);
    draw_window_bars(app, ui, frame);
    let snapshot = FrameSnapshot::read(app, ui, now, facts);
    let mut chrome = draw_chrome(app, ui, &snapshot);
    let video = draw_video(app, ui, &snapshot, &chrome);
    let video_rect = video.rect;
    draw_overlay_panel(app, ui, &snapshot, &mut chrome, &video);
    apply_video_input(app, ui, video.input, chrome.control_rect, snapshot.now);
    if !app.checkables.fullscreen {
        crate::ui::title_bar::resize_handles(ui);
    }
    draw_menus(app, ui, video_rect, chrome.control_rect);
    let effects = Effects {
        events_time,
        panels_time: chrome.panels_time,
    };
    // egui may run the frame twice for multi-pass layout: external effects
    // (mpv commands, file writes, playlist switches) must not repeat.
    let ctx = ui.ctx().clone();
    apply_once(&ctx, || effects.apply(app, ui, now));
}

/// Run `apply` exactly once per displayed frame: discarded passes are skipped.
fn apply_once<R>(ctx: &egui::Context, apply: impl FnOnce() -> R) -> Option<R> {
    if ctx.will_discard() {
        None
    } else {
        Some(apply())
    }
}

/// Work that must happen exactly once per displayed frame, after drawing.
struct Effects {
    events_time: Duration,
    panels_time: Duration,
}

impl Effects {
    /// Apply the deferred phase in its fixed order. Called on the final pass
    /// only (see [`apply_once`]).
    fn apply(self, app: &mut VidCraftApp, ui: &mut egui::Ui, now: Instant) {
        let Effects {
            mut events_time,
            panels_time,
        } = self;
        if app
            .updater
            .poll(app.settings.update_skipped_version().as_ref())
        {
            // Install succeeded: the new binary is on disk. Launch it (Linux)
            // or let the installer's relaunch run (Windows), then close the
            // old window. The old config and saved resume position are intact.
            if let Some(kind) = vidcraft_update::Kind::detect() {
                if let Err(error) = crate::install::relaunch_after_install(kind) {
                    notify_error(error);
                }
            }
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        // Start the held media once its first frame is actually on screen
        // (or the wait is over): the picture is painted by the callback of
        // the previous pass, so sound never runs ahead of the first frame.
        if let Some(deadline) = app.pending_autoplay {
            let shown = app
                .renderer
                .as_ref()
                .is_some_and(|renderer| renderer.take_rendered_frame());
            if autoplay_ready(shown, now, deadline) {
                app.pending_autoplay = None;
                let _ = app.player.play();
            }
        }
        if !app.checkables.fullscreen {
            app.pump_file_dialog(ui.ctx());
        }
        let jobs_start = Instant::now();
        // Apply any same-frame Shuffle toggle (menu/toolbar/shortcut) before
        // a completed folder scan orders its playlist.
        if app.playlist.order.shuffle() != app.checkables.shuffle {
            app.playlist.set_shuffle(app.checkables.shuffle);
        }
        let job_play = app.playlist.pump_jobs();
        let scan_started_playback = !job_play.is_empty();
        for index in job_play {
            app.play_playlist_index(index);
        }
        // PV_PAUSE with a startup folder: the scan finished and started index
        // 0 above, so hold/pause it now.
        if scan_started_playback && app.pause_at_startup {
            app.pause_at_startup = false;
            app.pending_autoplay = None;
            let _ = app.player.pause();
        }
        events_time += jobs_start.elapsed();
        app.run_commands(ui.ctx());
        app.seek
            .pump_seek_queue(&mut app.player, &app.settings, now);
        // Hand the screen back to the video once mpv reports the seek done.
        if app.seek.pump_handoff(&mut app.player, now) {
            // hover_thumbnail is deliberately kept: the tooltip is drawn
            // before the hover update next frame, so clearing it here blinks
            // the thumbnail off for one frame when playback starts.
            app.storyboard.overlay_thumbnail = None;
        }
        app.sync_checkable_effects(ui.ctx());
        app.handle_end_of_file();
        app.handle_dropped_files(ui.ctx());
        app.handle_startup_path();
        for index in app.playlist.poll_forwarded(ui.ctx(), &app.settings) {
            app.play_playlist_index(index);
        }
        app.seek
            .persist_resume(now, &mut app.settings, &app.player, &app.playlist.playlist);
        app.persist_ui_state(now);
        app.pump_mpris(ui.ctx());
        let playlist_rows = app.playlist.playlist.len();
        if let Some(perf) = &mut app.perf {
            perf.end_frame(events_time, panels_time, playlist_rows);
        }
    }
}

/// Normalize this frame's input and set up the frame timer.
fn begin_frame(app: &mut VidCraftApp, ui: &mut egui::Ui, now: Instant) -> InputFacts {
    // One normalization point per frame: window moves, focus and shortcut
    // policy all live in input_flow.
    let interaction_owned_elsewhere = app.chrome.dialogs.any_open()
        || app.chrome.dialog_purpose.is_some()
        || app.chrome.context_menu.is_some();
    let facts = app.input_flow.begin_frame(
        ui.ctx(),
        app.control_panel_state.last_panel_rect(),
        interaction_owned_elsewhere,
    );
    if let Some(perf) = &mut app.perf {
        perf.begin_frame(ui.ctx().cumulative_pass_nr());
    }
    // Fullscreen: hide the pointer after 3 s of stillness, restore it on
    // the next move. Scheduled repaint makes the hide fire with no input.
    app.chrome
        .update_cursor(ui, now, app.checkables.fullscreen);
    facts
}

/// Drain mpv events, poll async work and update every subsystem that is not
/// drawn directly. Returns the time spent in event handling.
fn update_subsystems(app: &mut VidCraftApp, ui: &mut egui::Ui, now: Instant) -> Duration {
    // mpv events update position/duration/pause/end state; drain them
    // before anything reads the player.
    let events_start = Instant::now();
    let player_started = Instant::now();
    // Drain mpv events; wakeup_callback already requested repaint when it
    // set WAKEUP_PENDING, so no extra request here (avoids redundant passes on Windows).
    let _ = app.player.process_events();
    let player_us = player_started.elapsed().as_micros();
    // Thumbnail decoder results arrive asynchronously.
    // Storyboard frames arrive from ffmpeg; upload a bounded number.
    let poll_started = Instant::now();
    app.storyboard.poll();
    let poll_us = poll_started.elapsed().as_micros();
    let events_time = events_start.elapsed();
    if std::env::var_os("PV_PLAYLIST_PROBE").is_some() {
        eprintln!(
            "APP pass={} player_us={} poll_us={} events_us={}",
            ui.ctx().cumulative_pass_nr(),
            player_us,
            poll_us,
            events_time.as_micros(),
        );
    }
    // Release the held first frame of a media switch: start as soon as a
    // frame is ready, or after the deadline so a broken file cannot
    // leave playback paused forever.
    if let Some(deadline) = app.pending_autoplay {
        // The frame is decoded: make sure this pass paints it, then the
        // deferred phase starts playback once the picture has been shown.
        if app
            .renderer
            .as_ref()
            .is_some_and(|renderer| renderer.has_pending_frame())
        {
            ui.ctx().request_repaint();
        }
        // While the first frame is held nothing else may repaint (the file
        // is paused and the window can be unfocused): wake up at the
        // deadline so playback is always released, even without input.
        ui.ctx()
            .request_repaint_after(deadline.saturating_duration_since(now));
    }
    // Center play indicator: only a deliberate pause, never a media
    // transition or the end of a file.
    app.pause_indicator.update(
        now,
        !shows_pause_indicator(
            app.pending_autoplay.is_some(),
            app.player.idle_active(),
            app.player.state() == PlaybackState::Paused,
        ),
    );
    if app.pause_indicator.is_animating() {
        ui.ctx().request_repaint();
    }
    // A new file was loaded: apply its saved subtitle choice, delay and
    // encoding, then resolve the default track.
    let generation = app.player.file_generation();
    if generation != app.subtitle.generation {
        app.subtitle.generation = generation;
        app.on_video_loaded();
    }
    app.subtitle.pump(&app.player, &mut app.checkables);
    app.seek
        .check_resume(&app.player, &mut app.settings, &app.playlist.playlist);
    app.storyboard.pump(
        ui.ctx(),
        app.pending_autoplay.is_some(),
        &app.player,
        &app.playlist.playlist,
    );
    // Nothing to draw while the first frame is held, and the first
    // track-list read would block the pass that paints that frame.
    if app.pending_autoplay.is_none() {
        app.visualizer
            .update(ui.ctx(), &app.player, &app.playlist.playlist, &app.settings, now);
    }
    app.eq
        .update(ui.ctx(), &app.player, &app.playlist.playlist, &mut app.settings, now);
    app.handle_shortcuts(ui.ctx());
    // Repaints are driven by mpv events and render updates (they call
    // request_repaint from their threads); autohide schedules its own
    // deadline.
    app.sync_ui_state();
    if let Some(renderer) = &app.renderer {
        // While a held first frame waits, leave the update signal for the
        // autoplay release above (it runs first next frame): consuming it here
        // would strand a paused video with no further frame callback.
        // The render update callback already requested repaint when it set the flag.
        if app.pending_autoplay.is_none() {
            let _ = renderer.take_update();
        }
    }
    events_time
}

/// Theme resolution plus the self-drawn title bar and toolbar.
fn draw_window_bars(app: &mut VidCraftApp, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
    // Resolve and apply the PhotoCraft-style appearance every time the
    // saved mode/slots (or the OS appearance in Auto) change.
    app.chrome.resolve_theme(ui, &app.settings);
    // Self-drawn window chrome (borderless window, custom title bar).
    // Fullscreen shows only the video, the control panel and the
    // right-click menu, so the title bar is skipped entirely.
    app.chrome.title_bar(
        ui,
        frame,
        &mut app.checkables,
        &app.ui_state,
        &mut app.settings,
    );
    app.chrome.toolbar(
        ui,
        &mut app.checkables,
        &app.settings,
        &app.ui_state,
        app.player.state() == PlaybackState::Playing,
    );
}

/// The horizontal space contract for this frame (runs after the window bars
/// consumed their space, so it cannot be read earlier).
fn compute_layout(app: &VidCraftApp, ui: &mut egui::Ui) -> crate::ui::layout::LayoutPlan {
    // The playlist dock is laid out BEFORE the control panel in both
    // placements, so it always spans the full height below the title bar
    // and the control panel is pushed to its left (stacked) instead of
    // sitting under it.
    // Playlist dock on the right (View > Playlist, Playlist > Show Playlist).
    // The layout plan owns the horizontal space contract: it clamps the
    // dock against the video floor (so the separator stops instead of
    // squeezing its neighbours) and degrades the dock - strip, then
    // hidden - when the window itself is too small. It runs every frame,
    // so a window resize is handled exactly like a separator drag.
    let frame_margin = egui::Frame::side_top_panel(ui.style())
        .total_margin()
        .sum()
        .x;
    let layout_input = crate::ui::layout::LayoutInput {
        region: ui.available_rect_before_wrap(),
        playlist: crate::ui::layout::PlaylistInput {
            visible: app.ui_state.effective_visible(ui_state::PLAYLIST_VISIBLE),
            collapsed: app.playlist.panel.collapsed,
            // The row width is content width; the panel's frame adds its
            // margins outside it (egui's side panel frame).
            min_width: app.playlist.panel.min_width + frame_margin,
            requested_width: app.playlist.width,
        },
        video_min: crate::ui::layout::VIDEO_MIN_SIZE,
    };
    let plan = crate::ui::layout::plan(layout_input);
    debug_assert!(plan.is_consistent(&layout_input));
    if std::env::var_os("PV_LAYOUT_PROBE").is_some() {
        eprintln!(
            "LAYOUT region={:?} playlist_min={} requested={} -> {:?} range={:?} taken={} content={:?} degraded={}",
            layout_input.region,
            layout_input.playlist.min_width,
            layout_input.playlist.requested_width,
            plan.playlist,
            plan.playlist_width,
            plan.playlist_taken,
            plan.content,
            plan.degraded,
        );
    }
    plan
}

/// Control panel placement and autohide policy for this frame.
fn control_panel_decision(
    app: &mut VidCraftApp,
    ui: &mut egui::Ui,
    snapshot: &FrameSnapshot,
) -> (bool, PlacementMode, control_panel::ControlPanelDecision) {
    let now = snapshot.now;
    let facts = snapshot.facts;
    // Control panel placement: stacked reserves space in the layout;
    // overlay floats above the video and is drawn after the central panel.
    let minimal = app.checkables.minimal_mode;
    let mode = control_panel::resolve_mode(
        app.ui_state.text(ui_state::CONTROL_PANEL_PLACEMENT),
        app.checkables.fullscreen,
    );
    // Fullscreen transiently forces autohide; the stored preference is
    // never written and applies again on exit.
    let autohide = control_panel::effective_autohide(
        snapshot.settings.autohide,
        app.checkables.fullscreen,
    );
    let hide_timeout = snapshot.settings.hide_timeout;
    let pointer = ui.ctx().input(|input| input.pointer.hover_pos());
    let panel_rect = app.control_panel_state.last_panel_rect();
    let interaction_blocked = facts.pointer_down
        || app.seek.seek_bar.is_scrubbing()
        || input_flow::panel_has_focus(ui.ctx(), panel_rect)
        || app.chrome.context_menu.is_some()
        || app.chrome.dialog_purpose.is_some()
        || app.chrome.dialogs.any_open();
    let decision = app.control_panel_state.update(control_panel::AutohideInput {
        now,
        pointer,
        panel_rect,
        autohide: autohide && !minimal,
        timeout: hide_timeout,
        playing: app.player.state() == PlaybackState::Playing,
        interaction_blocked,
        window_rect: ui.ctx().content_rect(),
    });
    if let Some(after) = decision.request_repaint_after {
        ui.ctx().request_repaint_after(after);
    }
    (minimal, mode, decision)
}

/// Playlist dock, hover preview and the stacked control panel.
fn draw_chrome(
    app: &mut VidCraftApp,
    ui: &mut egui::Ui,
    snapshot: &FrameSnapshot,
) -> ChromeLayout {
    let panels_start = Instant::now();
    let (minimal, mode, decision) = control_panel_decision(app, ui, snapshot);
    draw_playlist_dock(app, ui, snapshot);
    // The panel background for this frame: opaque when stacked, the
    // configured alpha when overlaying. Shared with the center indicator.
    let panel_background = control_panel::panel_background(
        app.chrome.tokens.chrome,
        mode,
        if mode == PlacementMode::Overlay {
            snapshot.panel_opacity
        } else {
            1.0
        },
    );
    let control_rect = draw_stacked_panel(
        app,
        ui,
        snapshot,
        minimal,
        mode,
        decision.hidden,
        panel_background,
    );
    ChromeLayout {
        minimal,
        mode,
        hidden: decision.hidden,
        panel_background,
        control_rect,
        panels_time: panels_start.elapsed(),
    }
}

/// The playlist dock and its hover preview.
fn draw_playlist_dock(app: &mut VidCraftApp, ui: &mut egui::Ui, snapshot: &FrameSnapshot) {
    let plan = &snapshot.layout;
    for action in app.playlist.show_dock(
        ui,
        playlist::DockContext {
            now: snapshot.now,
            plan,
            settings: &mut app.settings,
            checkables: &mut app.checkables,
            hover_image: app.storyboard.hover_image.take(),
            overlay_opacity: snapshot.panel_opacity,
            filmstrip: snapshot.settings.playlist_filmstrip,
        },
    ) {
        match action {
            playlist::DockAction::Play(index) => app.play_playlist_index(index),
            playlist::DockAction::AddFiles => {
                app.open_dialog(DialogPurpose::AddFiles, ui.ctx());
            }
            playlist::DockAction::SavePlaylist => {
                app.open_dialog(DialogPurpose::SavePlaylist, ui.ctx());
            }
            playlist::DockAction::LoadPlaylist => {
                app.open_dialog(DialogPurpose::LoadPlaylist, ui.ctx());
            }
        }
    }
    // Playlist hover preview: one keyframe slideshow at a time, driven
    // from the item under the pointer (the panel reports it every shown
    // frame). Leaving the item, dragging or hovering its remove button
    // stops it and releases its RAM.
    let hovered = if plan.playlist == crate::ui::layout::PlaylistState::Expanded {
        app.playlist.panel.hovered.as_ref()
    } else {
        None
    };
    app.storyboard.update_hover(
        ui.ctx(),
        snapshot.now,
        hovered,
        snapshot.settings.storyboard_enabled,
    );
}

/// The bottom (stacked) control panel; returns its rect.
fn draw_stacked_panel(
    app: &mut VidCraftApp,
    ui: &mut egui::Ui,
    snapshot: &FrameSnapshot,
    minimal: bool,
    mode: PlacementMode,
    hidden: bool,
    background: egui::Color32,
) -> egui::Rect {
    if minimal || mode != PlacementMode::Stacked || hidden {
        return egui::Rect::NOTHING;
    }
    let advanced_visible = snapshot.settings.advanced_visible;
    // No panel frame or separator: the panel must be exactly the
    // content frame the overlay also draws, so switching placements
    // moves nothing inside.
    let panel = egui::Panel::bottom("control-panel")
        .frame(egui::Frame::NONE)
        .show_separator_line(false)
        .show(ui, |ui| {
            control_panel::control_panel_ui(ui, background, advanced_visible, |ui| {
                app.control_panel_contents(
                    ui,
                    snapshot.now,
                    snapshot.facts,
                    snapshot.settings.seek,
                    snapshot.settings.storyboard_enabled,
                );
            });
        });
    // The panel's response rect is its outer content rect, which can
    // reach past the space the dock gave it; hit tests and autohide
    // must only ever see the visible part.
    let control_rect = panel.response.rect.intersect(snapshot.layout.content);
    app.control_panel_state.set_panel_rect(control_rect);
    control_rect
}

/// The video surface and the collapsed-playlist toggle drawn over it.
fn draw_video(
    app: &mut VidCraftApp,
    ui: &mut egui::Ui,
    snapshot: &FrameSnapshot,
    chrome: &ChromeLayout,
) -> VideoFrame {
    // No frame padding: the video surface sits flush against the edges.
    // While scrubbing (and until the exact frame is ready) the thumbnail
    // takes the video's place, covering exactly the same rect.
    let overlay_texture = app
        .storyboard
        .overlay_texture(app.seek.seek_bar.is_scrubbing(), app.seek.seek_handoff.is_some());
    // Title shown by the visualizer's fallback panel.
    let title = app
        .playlist
        .playlist
        .current_item()
        .map(|item| {
            if item.title.is_empty() {
                item.path.clone()
            } else {
                item.title.clone()
            }
        })
        .unwrap_or_default();
    let input = video::show(
        ui,
        video::Surface {
            picture: snapshot.picture,
            renderer: app.renderer.as_ref(),
            perf: app.perf.as_ref(),
            overlay_texture: overlay_texture.as_ref(),
            pause_indicator: &app.pause_indicator,
            visualizer: &mut app.visualizer,
            title: &title,
            resize_tracker: &mut app.video_resize,
            now: snapshot.now,
            canvas: app.chrome.tokens.canvas,
            panel_background: chrome.panel_background,
        },
    );
    let rect = input.rect;
    app.last_video_rect = Some(rect);

    // Collapsed playlist: a floating toggle over the video's top-right
    // corner. It reserves no layout space (the video owns the whole
    // content column) and sits above the video like the overlay control
    // panel at the bottom. The icon is flipped from the expanded header's
    // collapse chevron.
    if snapshot.layout.playlist == crate::ui::layout::PlaylistState::Collapsed {
        app.playlist.show_collapsed_toggle(
            ui,
            rect,
            &app.chrome.tokens,
            snapshot.panel_opacity,
        );
    }
    VideoFrame { rect, input }
}

/// The floating (overlay) control panel, then the subtitle margin that must
/// clear it.
fn draw_overlay_panel(
    app: &mut VidCraftApp,
    ui: &mut egui::Ui,
    snapshot: &FrameSnapshot,
    chrome: &mut ChromeLayout,
    video: &VideoFrame,
) {
    // Overlay control panel: an Area above the video, anchored to the
    // bottom of the video area (above the status bar when visible). Middle
    // order keeps it below menus and dialog windows, which are drawn later.
    if !chrome.minimal && chrome.mode == PlacementMode::Overlay && !chrome.hidden {
        let overlay_start = Instant::now();
        let window_rect = ui.ctx().content_rect();
        let offset = egui::vec2(video.rect.min.x, -(window_rect.max.y - video.rect.max.y));
        let advanced_visible = snapshot.settings.advanced_visible;
        let background = chrome.panel_background;
        let area = egui::Area::new(egui::Id::new("control-panel-overlay"))
            .order(egui::Order::Middle)
            .anchor(egui::Align2::LEFT_BOTTOM, offset)
            .show(ui.ctx(), |ui| {
                ui.set_width(video.rect.width());
                control_panel::control_panel_ui(ui, background, advanced_visible, |ui| {
                    app.control_panel_contents(
                        ui,
                        snapshot.now,
                        snapshot.facts,
                        snapshot.settings.seek,
                        snapshot.settings.storyboard_enabled,
                    );
                });
            });
        // The Area is anchored to the video and must stay inside it: the
        // transport row wraps instead of overflowing (layout contract).
        // +4: a wrapped row reports one item spacing past the last widget
        // it could not place (egui measurement, nothing is painted there).
        debug_assert!(
            area.response.rect.max.x <= video.rect.max.x + 4.0,
            "control panel {:?} escaped the video {:?}",
            area.response.rect,
            video.rect
        );
        chrome.control_rect = area.response.rect.intersect(video.rect);
        app.control_panel_state.set_panel_rect(chrome.control_rect);
        chrome.panels_time += overlay_start.elapsed();
    }

    // Keep subtitles above the control panel while it is visible. mpv's
    // margin is in 720p-scaled units: scale = video_height / 720.
    let video_height = video.rect.height().max(1.0);
    let panel_height = if chrome.control_rect == egui::Rect::NOTHING {
        0.0
    } else {
        chrome.control_rect.height()
    };
    app.subtitle
        .update_margin(&mut app.player, panel_height, video_height);
}

/// Feed the video's pointer events into the gesture recognizer, after every
/// panel exists: clicks on the control panel must never toggle playback.
fn apply_video_input(
    app: &mut VidCraftApp,
    ui: &mut egui::Ui,
    input: video::VideoInput,
    control_rect: egui::Rect,
    now: Instant,
) {
    for gesture in video::gestures(input, &mut app.gesture, ui.ctx(), control_rect, now) {
        app.apply_gesture(gesture, ui);
    }
}

/// Context menu, dialog windows and their outcomes, window geometry.
fn draw_menus(
    app: &mut VidCraftApp,
    ui: &mut egui::Ui,
    video_rect: egui::Rect,
    control_rect: egui::Rect,
) {
    // Right-click menus on the video surface and the control panel.
    app.chrome.context_menu(
        ui,
        video_rect,
        control_rect,
        &mut app.checkables,
        &mut app.settings,
        &mut app.ui_state,
    );

    // Preferences and Keyboard Shortcuts windows. Fullscreen shows only
    // the video, control panel and right-click menu; dialogs requested in
    // fullscreen leave it first (see leave_fullscreen_for_dialog), and any
    // dialog already open is hidden until fullscreen ends.
    if !app.checkables.fullscreen {
        let outcome = app.chrome.show_dialogs(ui.ctx(), &mut app.settings);
        if outcome.preferences_applied {
            let speed = app.settings.f64_setting(keys::PLAYBACK_DEFAULT_SPEED);
            let _ = app.player.set_speed(speed);
            if outcome.resume_history_cleared {
                app.seek.resume_offer = None;
            }
            app.subtitle.reload_prefs(
                &app.settings,
                &mut app.player,
                &mut app.checkables,
                &app.playlist.playlist,
            );
            notify_info("Preferences applied");
        }
        if let Some(enabled) = outcome.storyboard_enabled {
            app.storyboard.apply_enabled(
                enabled,
                &mut app.settings,
                &app.player,
                &app.playlist.playlist,
            );
        }
        if let Some(threads) = outcome.storyboard_threads {
            // Apply now: reload the active storyboard with the new thread
            // count (the cached keyframe grid is resumed, not rescanned).
            app.storyboard.set_threads(
                threads,
                &app.settings,
                &app.player,
                &app.playlist.playlist,
            );
        }
        if let Some(url) = outcome.open_url {
            app.open_paths(vec![PathBuf::from(url)], true);
        }
        app.draw_update_dialog(ui.ctx());
        draw_eq_panel(app, ui);
    }

    // Remember the window geometry for the next launch (saved on exit).
    app.chrome.track_window(ui);
}

fn draw_eq_panel(app: &mut VidCraftApp, ui: &mut egui::Ui) {
    if !app.eq_panel_open {
        return;
    }
    let mut open = app.eq_panel_open;
    let action = crate::ui::eq_panel::show(
        ui.ctx(),
        &mut open,
        &app.eq,
        &app.playlist.playlist,
        &app.player,
    );
    app.eq_panel_open = open;
    match action {
        crate::ui::eq_panel::EqPanelAction::None => {}
        crate::ui::eq_panel::EqPanelAction::SetEnabled(v) => {
            app.checkables.eq_enabled = v;
            app.eq.set_enabled(v, &mut app.settings);
        }
        crate::ui::eq_panel::EqPanelAction::SetBandCount(n) => {
            app.eq.set_band_count(n, &mut app.settings);
        }
        crate::ui::eq_panel::EqPanelAction::PreviewBand { index, gain_db } => {
            app.eq.preview_band(index, gain_db, &mut app.settings);
        }
        crate::ui::eq_panel::EqPanelAction::CommitBand { index, gain_db } => {
            app.eq.commit_band(index, gain_db, &mut app.settings);
            app.checkables.eq_enabled = app.eq.state().enabled;
        }
        crate::ui::eq_panel::EqPanelAction::ResetBand(index) => {
            app.eq.reset_band(index, &mut app.settings);
        }
        crate::ui::eq_panel::EqPanelAction::SetAutoPreamp(v) => {
            app.eq.set_auto_preamp(v, &mut app.settings);
        }
        crate::ui::eq_panel::EqPanelAction::SetPreamp(v) => {
            app.eq.set_preamp_db(v, &mut app.settings);
        }
        crate::ui::eq_panel::EqPanelAction::Preset(name) => {
            let _ = app.eq.apply_preset(&name, &mut app.settings);
            app.checkables.eq_enabled = app.eq.state().enabled;
        }
        crate::ui::eq_panel::EqPanelAction::Reset => {
            app.eq.reset(&mut app.settings);
            app.checkables.eq_enabled = app.eq.state().enabled;
        }
        crate::ui::eq_panel::EqPanelAction::Load => {
            app.open_dialog(crate::app::chrome::DialogPurpose::LoadEqPreset, ui.ctx());
        }
        crate::ui::eq_panel::EqPanelAction::Save => {
            app.open_dialog(crate::app::chrome::DialogPurpose::SaveEqPreset, ui.ctx());
        }
    }
    // Keep checkable synced (preset/load may enable/disable).
    app.checkables.eq_enabled = app.eq.state().enabled;
}

#[cfg(test)]
#[path = "../tests/app/frame.rs"]
mod tests;
