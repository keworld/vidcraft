//! Seek controller: seek bar state, throttled seek queue, scrub handoff,
//! A-B loop, chapter marks and resume memory. The transport row stays in the
//! app; this module owns everything about *where* playback is.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::input_flow::{InputFacts, InputFlow};
use crate::player::types::PlaybackState;
use crate::player::Player;
use crate::playlist::Playlist;
use crate::resume;
use crate::settings::Settings;
use crate::storyboard::service::{StoryboardService, ThumbnailHit};
use crate::ui::seek_bar;
use crate::ui_state::{self, UiState, UiValue};

use super::{notify_error, notify_info};
use crate::settings::keys;

/// After releasing a scrub, the thumbnail overlay stays until mpv reports the
/// seek finished (`PLAYBACK_RESTART`), then the video is shown again and
/// playback resumes if it was playing before.
#[derive(Debug, Clone, Copy)]
pub(super) struct SeekHandoff {
    deadline: Instant,
    resume: bool,
}

impl SeekHandoff {
    /// Safety net only: mpv always reports playback restart after a seek, but
    /// a lost event must not leave the thumbnail covering the video forever.
    pub(super) const TIMEOUT: Duration = Duration::from_secs(2);

    pub(super) fn new(now: Instant, resume: bool) -> Self {
        Self {
            deadline: now + Self::TIMEOUT,
            resume,
        }
    }

    /// The overlay can be removed: the seek is finished or time is up.
    /// `seeking` comes from mpv's playback-restart signal, not from
    /// `time-pos` (which jumps to the target before the new frame is drawn).
    pub(super) fn ready(&self, now: Instant, seeking: bool) -> bool {
        now >= self.deadline || !seeking
    }
}

/// Borrowed collaborators of one seek-bar frame.
pub(crate) struct SeekBarUi<'a> {
    pub(crate) player: &'a mut Player,
    /// Seek thresholds, resolved once by the frame snapshot.
    pub(crate) config: seek_bar::SeekBarConfig,
    /// Whether storyboard thumbnails are enabled this frame.
    pub(crate) storyboard_enabled: bool,
    pub(crate) playlist: &'a Playlist,
    pub(crate) ui_state: &'a mut UiState,
    pub(crate) input_flow: &'a mut InputFlow,
    pub(crate) panel_rect: Option<egui::Rect>,
    pub(crate) last_video_rect: Option<egui::Rect>,
    pub(crate) storyboard: &'a mut StoryboardService,
    pub(crate) hover_thumbnail: &'a mut Option<ThumbnailHit>,
    pub(crate) overlay_thumbnail: &'a mut Option<ThumbnailHit>,
}

/// Owns the seek bar widget state and every pending/implicit seek.
pub(crate) struct SeekController {
    pub(crate) seek_bar: seek_bar::SeekBarState,
    pub(crate) seek_queue: seek_bar::SeekQueue,
    /// Waiting for the exact seek before handing the screen back to the video.
    pub(crate) seek_handoff: Option<SeekHandoff>,
    /// Seek requested while nothing was loaded (after the video ended): it is
    /// applied once the reloaded file reports FILE_LOADED.
    pub(crate) pending_seek_after_load: Option<(usize, f64)>,
    /// Play state before a cursor drag paused the file (`Some` while dragging).
    pub(crate) scrub_resume: Option<bool>,
    pub(crate) ab_loop: Option<seek_bar::AbLoop>,
    /// Chapter ticks for the bar, rebuilt only when the player's chapter
    /// revision changes (a file's chapters may arrive after FILE_LOADED).
    pub(crate) chapter_marks: Vec<seek_bar::ChapterMark>,
    /// Revision the marks were built from.
    chapter_revision: u64,
    pub(crate) resume_offer: Option<f64>,
    pub(crate) resume_check_pending: bool,
    pub(crate) last_resume_save: Instant,
}

impl SeekController {
    pub(crate) fn new() -> Self {
        Self {
            seek_bar: seek_bar::SeekBarState::default(),
            seek_queue: seek_bar::SeekQueue::default(),
            seek_handoff: None,
            pending_seek_after_load: None,
            scrub_resume: None,
            ab_loop: None,
            chapter_marks: Vec::new(),
            chapter_revision: 0,
            resume_offer: None,
            resume_check_pending: false,
            last_resume_save: Instant::now(),
        }
    }

    // ----- seek bar -----------------------------------------------------

    /// Seek bar thresholds: wheel step and drag throttle from settings, the
    /// rest from the spec defaults (single source: SeekBarConfig).
    pub(crate) fn seek_config(&self, settings: &Settings) -> seek_bar::SeekBarConfig {
        seek_bar::SeekBarConfig {
            wheel_step: settings.f64_setting(keys::PLAYBACK_SEEK_STEP),
            drag_throttle: Duration::from_millis(
                settings.int_setting(keys::PLAYBACK_SEEK_THROTTLE_MS).max(0) as u64,
            ),
            ..seek_bar::SeekBarConfig::default()
        }
    }

    /// One pending seek at a time: while a seek runs, only the newest target
    /// is kept; intermediates are dropped (spec 4.3).
    pub(crate) fn pump_seek_queue(
        &mut self,
        player: &mut Player,
        settings: &Settings,
        now: Instant,
    ) {
        let throttle = if self.seek_bar.is_dragging() {
            self.seek_config(settings).drag_throttle
        } else {
            Duration::ZERO
        };
        // mpv reports a finished seek (playback restart) through is_seeking.
        if let Some((target, kind)) = self.seek_queue.poll(player.is_seeking(), now, throttle) {
            // Same end guard as the exact commits (seek to the end stays on
            // the last frame instead of closing the file).
            let target = seek_bar::clamp_seek_target(target, player.duration());
            if player
                .seek_absolute(target, kind == seek_bar::SeekKind::Fast)
                .is_err()
            {
                notify_error("Seek failed");
            }
        }
    }

    /// Exact seek with the spec's end guard; a failed command restores the
    /// engine position and reports concisely. Returns the playlist entry to
    /// reload when nothing was loaded (the caller starts it).
    pub(crate) fn seek_to_exact(
        &mut self,
        player: &mut Player,
        target: f64,
        playlist: &Playlist,
    ) -> Option<usize> {
        if player.idle_active() {
            // Playback ended (or stopped): nothing is loaded to seek. Reload
            // the current entry and apply the seek once it is ready.
            if let Some(index) = reload_target(true, playlist.current_index(), playlist.len()) {
                self.pending_seek_after_load = Some((index, target));
                return Some(index);
            }
            return None;
        }
        let duration = player.duration();
        let target = seek_bar::clamp_seek_target(target, duration);
        let previous = player.position();
        if player.seek_absolute(target, false).is_err() {
            let _ = player.seek_absolute(previous, false);
            notify_error("Seek failed");
        }
        None
    }

    /// Relative seek accumulated from the newest pending target, so quick
    /// repeated presses add up instead of restarting from the display.
    pub(crate) fn seek_by(&mut self, player: &Player, delta: f64) {
        let duration = player.duration();
        if !duration.is_finite() || duration <= 0.0 {
            return;
        }
        self.seek_queue
            .request_step(player.position(), delta, duration);
    }

    /// Position the next seek works from: the newest pending target, else the
    /// engine position.
    pub(crate) fn seek_base(&self, player: &Player) -> f64 {
        self.seek_queue
            .target()
            .unwrap_or_else(|| player.position())
    }

    /// Hand the screen back to the video once mpv reports the seek done.
    /// Returns true when a handoff finished this frame (the overlay is free).
    pub(crate) fn pump_handoff(&mut self, player: &mut Player, now: Instant) -> bool {
        if let Some(handoff) = self.seek_handoff {
            if handoff.ready(now, player.is_seeking()) {
                self.seek_handoff = None;
                // hover_thumbnail is deliberately kept by the caller: the
                // tooltip is drawn before the hover update next frame, so
                // clearing it here blinks the thumbnail off for one frame when
                // playback starts.
                if handoff.resume {
                    let _ = player.play();
                }
                return true;
            }
        }
        false
    }

    /// Draw the seek bar and apply scrubbing, queued seeks, the scrub handoff
    /// and thumbnail overlays. Returns the playlist entry to reload when a
    /// commit happened while nothing was loaded.
    pub(crate) fn seek_bar_ui(
        &mut self,
        ui: &mut egui::Ui,
        now: Instant,
        facts: InputFacts,
        context: SeekBarUi<'_>,
    ) -> Option<usize> {
        let SeekBarUi {
            player,
            config,
            storyboard_enabled,
            playlist,
            ui_state,
            input_flow,
            panel_rect,
            last_video_rect,
            storyboard,
            hover_thumbnail,
            overlay_thumbnail,
        } = context;
        self.sync_chapters(player);
        let mut reload = None;
        let duration = player.duration();
        let known = duration.is_finite() && duration > 0.0;
        let seekable = player.is_seekable();
        let enabled = known && seekable;
        let disabled_hint = if !known {
            "Unknown duration"
        } else if !seekable {
            "This file cannot be seeked"
        } else {
            ""
        };
        // While dragging the thumb follows the pointer and engine updates are
        // ignored (spec C2); pending shortcuts show their target too.
        let display_position = self
            .seek_bar
            .preview()
            .or_else(|| self.seek_queue.target())
            .or_else(|| pending_seek_target(self.pending_seek_after_load, playlist.current_index()))
            .unwrap_or_else(|| player.position());
        let show_remaining = ui_state.bool(ui_state::SHOW_REMAINING);
        // Hover thumbnail for the position under the pointer, resolved before
        // the bar paints: the image drawn this frame matches this frame's
        // cursor (no one-frame lag) and a click commits exactly what is shown.
        let hover_time = if enabled {
            self.seek_bar.track_rect().and_then(|rect| {
                ui.input(|input| input.pointer.hover_pos())
                    .filter(|pos| rect.contains(*pos))
                    .map(|pos| seek_bar::target_from_pointer(pos.x, rect, duration))
            })
        } else {
            None
        };
        if storyboard_enabled {
            match hover_time {
                Some(time) if storyboard.can_preview(time) => {
                    // A pending decode is exactly one frame behind: keep the
                    // previous image instead of blinking it off.
                    if let Some(hit) = storyboard.lookup(ui.ctx(), time) {
                        *hover_thumbnail = Some(hit);
                    }
                }
                _ => *hover_thumbnail = None,
            }
        } else {
            *hover_thumbnail = None;
        }
        // WYSIWYG: the hit time is exactly where a click will seek, so it is
        // always the current image.
        let tooltip_image = hover_thumbnail.as_ref().map(|hit| seek_bar::TooltipImage {
            time: hit.time,
            current: true,
            texture: &hit.texture,
        });
        let output = seek_bar::seek_bar_ui_ex(
            ui,
            &mut self.seek_bar,
            seek_bar::SeekBarInput {
                position: display_position,
                duration,
                ab: self.ab_loop,
                chapters: &self.chapter_marks,
                config,
                enabled,
                disabled_hint: if enabled { None } else { Some(disabled_hint) },
                show_remaining,
                preview_image: tooltip_image,
                video_rect: last_video_rect,
                tooltip_bottom: panel_rect.map(|rect| rect.top() - 10.0),
                now,
            },
        );
        // Focus-follows-pointer policy lives in input_flow; the app only
        // feeds it this frame's facts.
        let hovering_track = output
            .track_id
            .and_then(|id| ui.ctx().read_response(id))
            .is_some_and(|response| response.hovered());
        input_flow.settle_focus(ui.ctx(), facts, hovering_track, output.track_id);
        if output.toggle_remaining {
            let next = !show_remaining;
            ui_state.set(ui_state::SHOW_REMAINING, UiValue::Bool(next));
        }
        // A scrub (drag or wheel) freezes the picture: pause once, remember
        // whether it was playing, and resume when the scrub commits.
        if (output.drag_started || output.wheel_started) && self.scrub_resume.is_none() {
            // A previous release may still be waiting to hand the screen back:
            // keep its resume intent.
            let pending_resume = self.seek_handoff.take().map(|handoff| handoff.resume);
            let playing = pending_resume.unwrap_or(player.state() == PlaybackState::Playing);
            self.scrub_resume = Some(playing);
            let _ = player.pause();
        }
        if let Some(origin) = output.cancel_restore {
            self.seek_queue.cancel();
            self.seek_handoff = None;
            *overlay_thumbnail = None;
            let _ = player.seek_absolute(origin, false);
            if self.scrub_resume.take().unwrap_or(false) {
                let _ = player.play();
            }
        }
        // Hover and scrub are pure RAM lookups when storyboard is enabled.
        // When disabled, do no storyboard lookup/demand and no thumbnail overlay.
        // Whether the overlay image belongs to this frame's target. Decoding
        // is pipelined (at most one frame late), so a pending lookup must
        // keep the previous image instead of blanking the video.
        let mut overlay_fresh = false;
        if storyboard_enabled {
            if let Some(preview) = output.preview {
                // While a seek handoff covers the video, the overlay must keep the
                // image of the committed frame: replacing it with the hover image
                // would flash a different thumbnail just before playback resumes.
                if self.seek_handoff.is_none() {
                    if let Some(hit) = storyboard.lookup(ui.ctx(), preview.time) {
                        *overlay_thumbnail = Some(hit);
                        overlay_fresh = true;
                    }
                }
            }
            if self.seek_bar.is_dragging() {
                // Contract: dragging shows the SAME image in tooltip and overlay.
                if let Some(hit) = hover_thumbnail.clone() {
                    *overlay_thumbnail = Some(hit);
                    overlay_fresh = true;
                }
            }
        } else {
            *hover_thumbnail = None;
            if self.seek_handoff.is_none() {
                *overlay_thumbnail = None;
            }
            // Drag preview without storyboard: keyframe seek throttled.
            if let Some(target) = drag_preview_target(
                storyboard_enabled,
                self.seek_bar.is_dragging(),
                output.preview.map(|p| p.time),
            ) {
                self.seek_queue.request(target, seek_bar::SeekKind::Fast);
            }
        }
        if let Some(target) = output.commit {
            self.seek_queue.cancel();
            // WYSIWYG: a scrub release goes exactly to the image the overlay
            // showed, never to a nearby cursor coordinate - but only when that
            // image is this frame's; a one-frame-old overlay would commit a
            // stale keyframe, so the exact pointer target wins then.
            let target = if (output.drag_released || output.wheel_released) && overlay_fresh {
                let hit_time = overlay_thumbnail.as_ref().map(|hit| hit.time).unwrap_or(target);
                // WYSIWYG only for real nearby keyframes. Static cover art (a
                // single frame at t=0, common for mp3) must not hijack seeks.
                if (hit_time - target).abs() <= 30.0 { hit_time } else { target }
            } else {
                target
            };
            reload = self.seek_to_exact(player, target, playlist);
            if output.drag_released || output.wheel_released {
                let resume = self.scrub_resume.take().unwrap_or(false);
                // Keep the thumbnail overlay until mpv reports the seek done.
                self.seek_handoff = Some(SeekHandoff::new(now, resume));
            }
        }
        // Drop the overlay only when neither a scrub nor a seek handoff needs
        // it. This runs after the commit above: on the release frame the
        // handoff is already set, so the image shown during the drag stays up
        // until the new frame is ready instead of flashing the old one.
        if !self.seek_bar.is_scrubbing() && self.seek_handoff.is_none() {
            *overlay_thumbnail = None;
        }
        reload
    }

    // ----- A-B loop -----------------------------------------------------

    /// Set A: mark it on the seek bar (and drop any previous B).
    pub(crate) fn set_ab_a(&mut self, player: &mut Player, a: f64) {
        self.ab_loop = Some(seek_bar::AbLoop { a, b: None });
        let _ = player.set_ab_loop(0.0, 0.0, true);
        notify_info(format!("A = {} (set B next)", seek_bar::format_time(a)));
    }

    /// Set B: mark it, jump back to A and loop (mpv's ab-loop does the loop).
    pub(crate) fn set_ab_b(&mut self, player: &mut Player, b: f64) {
        let Some(ab) = self.ab_loop else {
            notify_error("Set A before B");
            return;
        };
        if b <= ab.a {
            notify_error("B must be after A");
            return;
        }
        self.ab_loop = Some(seek_bar::AbLoop {
            a: ab.a,
            b: Some(b),
        });
        let _ = player.set_ab_loop(ab.a, b, false);
        let _ = player.seek_absolute(ab.a, false);
        let _ = player.play();
        notify_info(format!(
            "A-B loop {}-{}",
            seek_bar::format_time(ab.a),
            seek_bar::format_time(b)
        ));
    }

    /// Clear the A-B loop and mpv's markers.
    pub(crate) fn clear_ab(&mut self, player: &mut Player) {
        self.ab_loop = None;
        let _ = player.set_ab_loop(0.0, 0.0, true);
        notify_info("A-B loop cleared");
    }

    /// `L` cycles A, then B, then clears the A-B loop.
    pub(crate) fn cycle_ab(&mut self, player: &mut Player) {
        match seek_bar::ab_cycle_step(self.ab_loop) {
            seek_bar::AbCycleStep::SetA => {
                let a = self.seek_base(player);
                self.set_ab_a(player, a);
            }
            seek_bar::AbCycleStep::SetB => {
                let b = self.seek_base(player);
                self.set_ab_b(player, b);
            }
            seek_bar::AbCycleStep::Clear => self.clear_ab(player),
        }
    }

    // ----- resume memory ------------------------------------------------

    fn resume_enabled(&self, settings: &Settings) -> bool {
        settings.get_bool(resume::ENABLED_KEY).unwrap_or(true)
    }

    /// Persist the current position when it is meaningful. Returns nothing;
    /// the config file is only rewritten when the stored value changed.
    pub(crate) fn save_resume_now(
        &mut self,
        settings: &mut Settings,
        player: &Player,
        playlist: &Playlist,
    ) {
        if !self.resume_enabled(settings) {
            return;
        }
        let Some(path) = playlist.current_item().map(|item| item.path.clone()) else {
            return;
        };
        let duration = player.duration();
        if duration <= 0.0 || player.idle_active() {
            return;
        }
        if resume::save(settings, Path::new(&path), player.position(), duration) {
            let _ = settings.save();
        }
    }

    /// Every 5 s while a file is open (spec §3.4).
    pub(crate) fn persist_resume(
        &mut self,
        now: Instant,
        settings: &mut Settings,
        player: &Player,
        playlist: &Playlist,
    ) {
        if now.saturating_duration_since(self.last_resume_save)
            < Duration::from_secs(resume::SAVE_INTERVAL_SECONDS)
        {
            return;
        }
        self.last_resume_save = now;
        self.save_resume_now(settings, player, playlist);
    }

    /// Once per loaded file: if a valid position was remembered, seek there
    /// and offer "Watch from start".
    pub(crate) fn check_resume(
        &mut self,
        player: &Player,
        settings: &mut Settings,
        playlist: &Playlist,
    ) {
        if !self.resume_check_pending {
            return;
        }
        let duration = player.duration();
        if duration <= 0.0 || player.idle_active() {
            return;
        }
        self.resume_check_pending = false;
        // An explicit seek after the end wins over the resume offer. It goes
        // through the queue so the thumb shows the target immediately instead
        // of falling back to 0 while the reloaded file seeks.
        if let Some((index, target)) = self.pending_seek_after_load.take() {
            if playlist.current_index() == Some(index) {
                self.seek_queue.request(target, seek_bar::SeekKind::Exact);
            }
            return;
        }
        if !self.resume_enabled(settings) {
            return;
        }
        let Some(path) = playlist.current_item().map(|item| item.path.clone()) else {
            return;
        };
        if let Some(position) = resume::load(settings, Path::new(&path), duration) {
            self.resume_offer = Some(position);
            // Same reason: show the resume target on the thumb right away.
            self.seek_queue.request(position, seek_bar::SeekKind::Exact);
        }
    }

    /// Drop the offer, forget the saved position and go back to 0.
    pub(crate) fn start_over(
        &mut self,
        player: &mut Player,
        settings: &mut Settings,
        playlist: &Playlist,
    ) -> Option<usize> {
        self.resume_offer = None;
        if let Some(path) = playlist.current_item().map(|item| item.path.clone()) {
            if resume::clear(settings, Path::new(&path)) {
                let _ = settings.save();
            }
        }
        self.seek_to_exact(player, 0.0, playlist)
    }

    /// Drop the stored resume position of the current media (it was
    /// finished, not interrupted).
    pub(crate) fn forget_resume_for_current(
        &mut self,
        settings: &mut Settings,
        playlist: &Playlist,
    ) {
        self.resume_offer = None;
        let Some(path) = playlist.current_item().map(|item| item.path.clone()) else {
            return;
        };
        if resume::clear(settings, Path::new(&path)) {
            let _ = settings.save();
        }
    }

    /// Rebuild the chapter marks when the player's chapter list changed.
    pub(crate) fn sync_chapters(&mut self, player: &Player) {
        if let Some(marks) = chapter_marks_if_stale(
            &mut self.chapter_revision,
            player.chapters_revision(),
            player.chapters(),
        ) {
            self.chapter_marks = marks;
        }
    }

    /// A new video is loaded: chapter marks and resume memory belong to it.
    pub(crate) fn on_video_loaded(&mut self, player: &Player) {
        self.sync_chapters(player);
        self.resume_offer = None;
        self.resume_check_pending = true;
        self.last_resume_save = Instant::now();
        self.scrub_resume = None;
        self.seek_handoff = None;
    }
}

/// Marks for the current chapter list, or `None` while the cached revision
/// is still current.
fn chapter_marks_if_stale(
    cached_revision: &mut u64,
    revision: u64,
    chapters: &[crate::player::Chapter],
) -> Option<Vec<seek_bar::ChapterMark>> {
    if *cached_revision == revision {
        return None;
    }
    *cached_revision = revision;
    Some(
        chapters
            .iter()
            .map(|chapter| seek_bar::ChapterMark {
                time: chapter.time,
                title: chapter.title.clone(),
            })
            .collect(),
    )
}

/// Playlist entry to reload when an action needs a loaded file again
/// (`current`, else the first entry), or None when idle with nothing to play.
pub(super) fn reload_target(
    idle: bool,
    current: Option<usize>,
    playlist_len: usize,
) -> Option<usize> {
    if !idle {
        return None;
    }
    current.or((playlist_len > 0).then_some(0))
}

/// Target to paint while a reloaded file still owes an explicit seek: only
/// for the entry it was requested on.
pub(super) fn pending_seek_target(
    pending: Option<(usize, f64)>,
    current: Option<usize>,
) -> Option<f64> {
    match pending {
        Some((index, target)) if Some(index) == current => Some(target),
        _ => None,
    }
}

/// When storyboard is disabled, dragging the seek thumb previews by keyframe
/// seek (handled by caller). Returns the target time to request, if any.
pub(super) fn drag_preview_target(
    storyboard_enabled: bool,
    dragging: bool,
    preview: Option<f64>,
) -> Option<f64> {
    if storyboard_enabled || !dragging {
        return None;
    }
    preview
}

#[cfg(test)]
#[path = "../tests/app/seek.rs"]
mod tests;
