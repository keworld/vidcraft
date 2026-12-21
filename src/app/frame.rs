//! Per-frame orchestration: input normalization, subsystem updates, panel
//! order and deferred work. Kept out of the composition root so `app/mod.rs`
//! stays the assembly, not the frame loop.

use super::*;

/// One UI frame of the application.
pub(crate) fn frame(app: &mut VidCraftApp, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let now = Instant::now();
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
        // mpv events update position/duration/pause/end state; drain them
        // before anything reads the player.
        let events_start = Instant::now();
        let player_started = Instant::now();
        if app.player.process_events() {
            ui.ctx().request_repaint();
        }
        let player_us = player_started.elapsed().as_micros();
        // Thumbnail decoder results arrive asynchronously.
        // Storyboard frames arrive from ffmpeg; upload a bounded number.
        let poll_started = Instant::now();
        app.storyboard.poll();
        let poll_us = poll_started.elapsed().as_micros();
        let mut events_time = events_start.elapsed();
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
            let frame_ready = app
                .renderer
                .as_ref()
                .is_some_and(|renderer| renderer.take_update());
            if frame_ready {
                ui.ctx().request_repaint();
            }
            if autoplay_ready(frame_ready, now, deadline) {
                app.pending_autoplay = None;
                let _ = app.player.play();
            }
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
        app.storyboard
            .pump(app.pending_autoplay.is_some(), &app.player, &app.playlist.playlist);
        app.handle_shortcuts(ui.ctx());
        // Repaints are driven by mpv events and render updates (they call
        // request_repaint from their threads); autohide schedules its own
        // deadline.
        app.sync_ui_state();

        if let Some(renderer) = &app.renderer {
            if renderer.take_update() {
                ui.ctx().request_repaint();
            }
        }

        // Resolve and apply the PhotoCraft-style appearance every time the
        // saved mode/slots (or the OS appearance in Auto) change.
        app.chrome.resolve_theme(ui, &app.settings);

        let panels_start = Instant::now();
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
            app.settings.bool_setting("controls/autohide"),
            app.checkables.fullscreen,
        );
        let hide_timeout = Duration::from_millis(
            app.settings
                .get_int("controls/hideTimeoutMs")
                .unwrap_or(5000)
                .max(0) as u64,
        );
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
        let frame_margin = egui::Frame::side_top_panel(ui.style()).total_margin().sum().x;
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
        for action in app.playlist.show_dock(
            ui,
            now,
            &plan,
            &mut app.settings,
            &mut app.checkables,
            app.storyboard.hover_image.take(),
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
            app.playlist.panel.hovered.clone()
        } else {
            None
        };
        let storyboard_enabled = app.settings.bool_setting("storyboard/enabled");
        app.storyboard
            .update_hover(ui.ctx(), now, hovered.as_ref(), storyboard_enabled);

        // The panel background for this frame: opaque when stacked, the
        // configured alpha when overlaying. Shared with the center indicator.
        let panel_opacity = app
            .settings
            .get_f64("controls/overlayOpacity")
            .unwrap_or(0.85) as f32;
        let panel_background = control_panel::panel_background(
            app.chrome.tokens.chrome,
            mode,
            if mode == PlacementMode::Overlay {
                panel_opacity
            } else {
                1.0
            },
        );
        let mut control_rect = egui::Rect::NOTHING;
        if !minimal && mode == PlacementMode::Stacked && !decision.hidden {
            let advanced_visible = app
                .settings
                .get_bool("controls/advancedVisible")
                .unwrap_or(false);
            let background = panel_background;
            // No panel frame or separator: the panel must be exactly the
            // content frame the overlay also draws, so switching placements
            // moves nothing inside.
            let panel = egui::Panel::bottom("control-panel")
                .frame(egui::Frame::NONE)
                .show_separator_line(false)
                .show(ui, |ui| {
                    control_panel::control_panel_ui(ui, background, advanced_visible, |ui| {
                        app.control_panel_contents(ui, now, facts);
                    });
                });
            // The panel's response rect is its outer content rect, which can
            // reach past the space the dock gave it; hit tests and autohide
            // must only ever see the visible part.
            control_rect = panel.response.rect.intersect(plan.content);
            app.control_panel_state.set_panel_rect(control_rect);
        }

        let mut panels_time = panels_start.elapsed();

        // No frame padding: the video surface sits flush against the edges.
        // While scrubbing (and until the exact frame is ready) the thumbnail
        // takes the video's place, covering exactly the same rect.
        let overlay_texture = app
            .storyboard
            .overlay_texture(app.seek.seek_bar.is_scrubbing(), app.seek.seek_handoff.is_some());
        let video_input = video::show(
            ui,
            &app.player,
            app.renderer.as_ref(),
            app.perf.as_ref(),
            overlay_texture.as_ref(),
            &app.pause_indicator,
            &mut app.last_video_width,
            app.chrome.tokens.canvas,
            panel_background,
        );
        let video_rect = video_input.rect;
        app.last_video_rect = Some(video_rect);

        // Collapsed playlist: a floating toggle over the video's top-right
        // corner. It reserves no layout space (the video owns the whole
        // content column) and sits above the video like the overlay control
        // panel at the bottom. The icon is flipped from the expanded header's
        // collapse chevron.
        if plan.playlist == crate::ui::layout::PlaylistState::Collapsed {
            app.playlist.show_collapsed_toggle(
                ui,
                video_rect,
                &app.chrome.tokens,
                &app.settings,
            );
        }

        // Overlay control panel: an Area above the video, anchored to the
        // bottom of the video area (above the status bar when visible). Middle
        // order keeps it below menus and dialog windows, which are drawn later.
        if !minimal && mode == PlacementMode::Overlay && !decision.hidden {
            let overlay_start = Instant::now();
            let window_rect = ui.ctx().content_rect();
            let offset = egui::vec2(video_rect.min.x, -(window_rect.max.y - video_rect.max.y));
            let advanced_visible = app
                .settings
                .get_bool("controls/advancedVisible")
                .unwrap_or(false);
            let background = panel_background;
            let area = egui::Area::new(egui::Id::new("control-panel-overlay"))
                .order(egui::Order::Middle)
                .anchor(egui::Align2::LEFT_BOTTOM, offset)
                .show(ui.ctx(), |ui| {
                    ui.set_width(video_rect.width());
                    control_panel::control_panel_ui(ui, background, advanced_visible, |ui| {
                        app.control_panel_contents(ui, now, facts);
                    });
                });
            // The Area is anchored to the video and must stay inside it: the
            // transport row wraps instead of overflowing (layout contract).
            // +4: a wrapped row reports one item spacing past the last widget
            // it could not place (egui measurement, nothing is painted there).
            debug_assert!(
                area.response.rect.max.x <= video_rect.max.x + 4.0,
                "control panel {:?} escaped the video {:?}",
                area.response.rect,
                video_rect
            );
            control_rect = area.response.rect.intersect(video_rect);
            app.control_panel_state.set_panel_rect(control_rect);
            panels_time += overlay_start.elapsed();
        }

        // Keep subtitles above the control panel while it is visible. mpv's
        // margin is in 720p-scaled units: scale = video_height / 720.
        let video_height = video_rect.height().max(1.0);
        let panel_height = if control_rect == egui::Rect::NOTHING {
            0.0
        } else {
            control_rect.height()
        };
        app.subtitle
            .update_margin(&mut app.player, panel_height, video_height);

        // Feed pointer events from egui into the gesture recognizer, after all
        // panels exist: clicks on the control panel must never toggle playback.
        for gesture in
            video::gestures(video_input, &mut app.gesture, ui.ctx(), control_rect, now)
        {
            app.apply_gesture(gesture, ui);
        }

        if !app.checkables.fullscreen {
            crate::ui::title_bar::resize_handles(ui);
        }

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
                let speed = app.settings.f64_setting("playback/defaultSpeed");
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
        }

        // Remember the window geometry for the next launch (saved on exit).
        app.chrome.track_window(ui);

        // Deferred work: dialogs, background jobs, queued commands and the
        // playlist sequencer run once per frame after every UI surface.
        if !app.checkables.fullscreen {
            app.pump_file_dialog(ui.ctx());
        }
        let jobs_start = Instant::now();
        for index in app.playlist.pump_jobs() {
            app.play_playlist_index(index);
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
        let playlist_rows = app.playlist.playlist.len();
        if let Some(perf) = &mut app.perf {
            perf.end_frame(events_time, panels_time, playlist_rows);
        }
}
