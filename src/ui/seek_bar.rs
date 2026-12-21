//! VLC-style seek bar: pure math + egui drawing (port of SeekSlider).
//! Groove 4/6 px, handle 12 px, drag throttle ~250 ms, hover bubble, A-B markers.
//!
//! `seek_bar_ui_ex` is the spec-compliant widget (track 4/8 px, 26 px hit area,
//! drag state machine, time labels, chapter ticks, A-B region, keyboard and
//! accessibility). The original helpers stay untouched for API compatibility.

use std::time::{Duration, Instant};

use egui::{Color32, Pos2, Rect, Stroke, Vec2};

use crate::ui::seek_pointer::{self, SeekCursorTracker, TrackGeometry};

/// Position -> [0, 1] fraction.
pub fn fraction(position: f64, duration: f64) -> f32 {
    if !duration.is_finite() || duration <= 0.0 || !position.is_finite() {
        return 0.0;
    }
    (position / duration).clamp(0.0, 1.0) as f32
}

/// [0, 1] fraction -> seconds.
pub fn position_from_fraction(value: f32, duration: f64) -> f64 {
    if !duration.is_finite() || duration <= 0.0 {
        return 0.0;
    }
    (value.clamp(0.0, 1.0) as f64) * duration
}

/// Format seconds as mm:ss (or h:mm:ss for long media).
pub fn format_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "0:00".to_string();
    }
    let total = seconds as u64;
    let secs = total % 60;
    let minutes = (total / 60) % 60;
    let hours = total / 3600;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

/// Drag command throttle (~250 ms in the source).
pub fn should_emit(last: Option<Instant>, now: Instant, throttle: Duration) -> bool {
    match last {
        None => true,
        Some(last) => now.duration_since(last) >= throttle,
    }
}

/// A-B loop marks: A is shown as soon as it is set, B once the loop is complete.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AbLoop {
    pub a: f64,
    pub b: Option<f64>,
}

/// Marker fractions of the A and (once set) B points, as fractions of duration.
pub fn ab_markers(ab: AbLoop, duration: f64) -> (Option<f32>, Option<f32>) {
    if !duration.is_finite() || duration <= 0.0 || ab.a < 0.0 || ab.a > duration {
        return (None, None);
    }
    let a = Some(fraction(ab.a, duration));
    let b = ab
        .b
        .filter(|b| *b > ab.a && *b <= duration)
        .map(|b| fraction(b, duration));
    (a, b)
}

/// Paint the VLC-style groove (background track + elapsed part) shared by
/// the seek bar and the volume slider; returns the groove rect.
pub fn paint_groove(painter: &egui::Painter, rect: Rect, value: f32) -> Rect {
    let value = value.clamp(0.0, 1.0);
    let y = rect.center().y - 3.0..=rect.center().y + 3.0;
    let groove = Rect::from_x_y_ranges(rect.min.x..=rect.max.x, y.clone());
    painter.rect_filled(groove, 3.0, Color32::from_gray(60));
    let elapsed =
        Rect::from_x_y_ranges(rect.min.x..=rect.min.x + rect.width() * value, y);
    painter.rect_filled(elapsed, 3.0, Color32::from_rgb(80, 160, 255));
    groove
}


// ----- spec-compliant seek bar (SB-01..SB-15) ------------------------------

/// Track height at rest (spec SB-01).
pub const TRACK_HEIGHT: f32 = 4.0;
/// Track height while hovered or dragged.
pub const TRACK_HOVER_HEIGHT: f32 = 8.0;
/// Minimum pointer hit area (spec: at least 24 px).
pub const HIT_HEIGHT: f32 = 26.0;
/// Thumb radius at rest and while hovered/dragged.
pub const THUMB_RADIUS: f32 = 6.0;
pub const THUMB_RADIUS_ACTIVE: f32 = 8.0;
/// Distance kept from the end so seeking to the end stops on the last frame
/// instead of ending the file (spec §5: "Tua đến cuối").
pub const END_GUARD_SECONDS: f64 = 0.05;
/// Chapter ticks closer than this on screen are merged (spec §5).
pub const CHAPTER_MERGE_PX: f32 = 4.0;
/// Time without cursor movement after which the preview is refined with one
/// exact seek (slow hand = fine frame, fast hand = keyframe fast-forward).
pub const PREVIEW_SETTLE: Duration = Duration::from_millis(80);
/// Time constant (seconds) of the thumb's spring follow. The spring starts
/// from rest (ease-in), glides and settles without overshoot, so a fast cursor
/// jump is seen sliding instead of teleporting.
pub const THUMB_SPRING_TAU: f32 = 0.07;
/// Tighter follow for discrete wheel steps (no long slide after a notch).
pub const WHEEL_SPRING_TAU: f32 = 0.02;

/// Configurable thresholds of the seek bar. The app fills them from settings;
/// the defaults match the specification.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeekBarConfig {
    pub wheel_step: f64,
    pub drag_throttle: Duration,
    pub page_step: f64,
    pub track_height: f32,
    pub track_hover_height: f32,
}

impl Default for SeekBarConfig {
    fn default() -> Self {
        Self {
            wheel_step: 5.0,
            drag_throttle: Duration::from_millis(250),
            page_step: 60.0,
            track_height: TRACK_HEIGHT,
            track_hover_height: TRACK_HOVER_HEIGHT,
        }
    }
}

/// One chapter marker on the bar. `time` is in seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct ChapterMark {
    pub time: f64,
    pub title: String,
}

/// Pointer x -> [0, 1] fraction over the track (spec 4.1).
pub fn pointer_fraction(x: f32, left: f32, width: f32) -> f32 {
    if !width.is_finite() || width <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    ((x - left) / width).clamp(0.0, 1.0)
}

/// Pointer x -> target time inside `rect`.
pub fn target_from_pointer(x: f32, rect: Rect, duration: f64) -> f64 {
    position_from_fraction(pointer_fraction(x, rect.min.x, rect.width()), duration)
}

/// Clamp a seek target so the end of the file stays the last frame instead of
/// closing the file.
pub fn clamp_seek_target(target: f64, duration: f64) -> f64 {
    if !target.is_finite() {
        return 0.0;
    }
    if !duration.is_finite() || duration <= 0.0 {
        return target.max(0.0);
    }
    target.clamp(0.0, (duration - END_GUARD_SECONDS).max(0.0))
}

/// Fixed-width time label: `MM:SS` under an hour, `H:MM:SS` from an hour.
pub fn format_time_fixed(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "00:00".to_string();
    }
    let total = seconds as u64;
    let secs = total % 60;
    let minutes = (total / 60) % 60;
    let hours = total / 3600;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}")
    }
}

/// Time left, as the toggled label shows it (`-MM:SS`).
pub fn format_remaining(position: f64, duration: f64) -> String {
    let remaining = (duration - position).max(0.0);
    format!("-{}", format_time_fixed(remaining))
}

/// Target after a relative step, clamped to the media and to the end guard.
pub fn step_target(base: f64, delta: f64, duration: f64) -> f64 {
    clamp_seek_target(base + delta, duration)
}

/// Target for a digit key (0 = 0 %, 9 = 90 %) or None without a duration.
pub fn percent_target(digit: u32, duration: f64) -> Option<f64> {
    if digit > 9 || !duration.is_finite() || duration <= 0.0 {
        return None;
    }
    Some(clamp_seek_target(duration * f64::from(digit) / 10.0, duration))
}

/// Merge marker fractions closer than `min_px` on a track `width` px wide.
pub fn group_markers(fractions: &[f32], width: f32, min_px: f32) -> Vec<f32> {
    let mut sorted: Vec<f32> = fractions
        .iter()
        .copied()
        .filter(|f| f.is_finite())
        .map(|f| f.clamp(0.0, 1.0))
        .collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<f32> = Vec::new();
    let mut last_seen: Option<f32> = None;
    for fraction in sorted {
        let close = last_seen.is_some_and(|last| (fraction - last) * width < min_px);
        last_seen = Some(fraction);
        if !close {
            out.push(fraction);
        }
    }
    out
}

/// Chapter containing `time` (the last chapter starting at or before it).
pub fn chapter_at(chapters: &[ChapterMark], time: f64) -> Option<&ChapterMark> {
    chapters
        .iter()
        .filter(|chapter| chapter.time <= time + f64::EPSILON)
        .max_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal))
}

/// A-B region as fractions (only when the loop is complete and valid).
pub fn ab_region(ab: AbLoop, duration: f64) -> Option<(f32, f32)> {
    let (a, b) = ab_markers(ab, duration);
    match (a, b) {
        (Some(a), Some(b)) if b > a => Some((a, b)),
        _ => None,
    }
}

/// What the next press of the A-B loop key does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbCycleStep {
    SetA,
    SetB,
    Clear,
}

/// `L` cycles: set A, then B, then clear.
pub fn ab_cycle_step(ab: Option<AbLoop>) -> AbCycleStep {
    match ab {
        None => AbCycleStep::SetA,
        Some(loop_marks) if loop_marks.b.is_none() => AbCycleStep::SetB,
        Some(_) => AbCycleStep::Clear,
    }
}

/// Drag state machine (Idle/Dragging, spec 4.2). Owned by the app; the widget
/// updates it and returns throttled previews plus the exact target on release.
///
/// The thumb target is mapped ABSOLUTELY from the cursor through
/// [`crate::ui::seek_pointer`]: when the cursor stops, the thumb converges to
/// the cursor x (clamped to the track), no matter how fast it moved or whether
/// it left the window. The painted thumb eases toward that target for a few
/// frames (smooth motion from sparse pointer samples); seek commands are
/// throttled separately.
/// How a scrub started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrubSource {
    Drag,
    Wheel,
}

/// One scrub session (pointer drag or wheel). `target` is the commit value;
/// `preview` is the painted thumb time that both preview features consume.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Scrub {
    source: ScrubSource,
    origin: f64,
    /// Absolute target (what a release/settle commits).
    target: f64,
    /// Last painted preview time.
    preview: f64,
    /// Wheel only: arrival of the last notch (the session ends on idle).
    last_notch: Option<Instant>,
}

/// One frame of a scrub.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrubUpdate {
    /// Time under the painted thumb.
    pub time: f64,
    /// A wheel session went idle and must commit now.
    pub released: bool,
}

/// A wheel scrub ends after this idle time (like releasing a drag).
pub const WHEEL_SETTLE: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Default)]
pub struct SeekBarState {
    scrub: Option<Scrub>,
    cursor: SeekCursorTracker,
    /// Smoothed thumb fraction actually painted while scrubbing.
    shown_fraction: f32,
    /// Spring velocity of the painted thumb (fraction per second).
    shown_velocity: f32,
    last_frame: Option<Instant>,
    /// Target fraction of the last update and when it last moved, to know when
    /// the hand has settled (then the thumb snaps exactly).
    last_fraction: Option<f32>,
    last_move: Option<Instant>,
    /// Rect of the track from the last painted frame. Lets the app compute the
    /// hovered time (and its thumbnail) before this frame is drawn.
    track_rect: Option<Rect>,
}

impl SeekBarState {
    /// Track rect painted on the previous frame, if any.
    pub fn track_rect(&self) -> Option<Rect> {
        self.track_rect
    }

    /// A scrub of any source is active.
    pub fn is_scrubbing(&self) -> bool {
        self.scrub.is_some()
    }

    /// A pointer drag (not a wheel scrub) is active.
    pub fn is_dragging(&self) -> bool {
        matches!(
            self.scrub,
            Some(Scrub {
                source: ScrubSource::Drag,
                ..
            })
        )
    }

    /// Thumb position while scrubbing (overrides engine updates, spec C2).
    pub fn preview(&self) -> Option<f64> {
        self.scrub.map(|scrub| scrub.preview)
    }

    /// Smoothed thumb fraction painted this frame.
    pub fn shown(&self) -> Option<f32> {
        self.last_frame?;
        self.scrub.map(|_| self.shown_fraction)
    }

    /// Position before the scrub, for Esc cancellation.
    pub fn origin(&self) -> Option<f64> {
        self.scrub.map(|scrub| scrub.origin)
    }

    /// Start a pointer drag at `origin` (the current playback position).
    pub fn begin(&mut self, origin: f64) {
        self.scrub = Some(Scrub {
            source: ScrubSource::Drag,
            origin,
            target: origin,
            preview: origin,
            last_notch: None,
        });
        // Snap on the first frame, then glide.
        self.last_frame = None;
        self.shown_velocity = 0.0;
        self.last_fraction = None;
        self.last_move = None;
    }

    /// Feed a wheel notch. The first one starts a wheel scrub at `position`;
    /// later ones accumulate from the session target. Returns false when a
    /// pointer drag owns the bar.
    pub fn wheel_notch(
        &mut self,
        position: f64,
        duration: f64,
        delta: f64,
        now: Instant,
    ) -> bool {
        match self.scrub.as_mut() {
            Some(scrub) if scrub.source == ScrubSource::Wheel => {
                scrub.target = step_target(scrub.target, delta, duration);
                scrub.last_notch = Some(now);
                // Restart the spring from rest for every notch: no carried
                // momentum when the wheel reverses direction.
                self.shown_velocity = 0.0;
                true
            }
            Some(_) => false,
            None => {
                self.scrub = Some(Scrub {
                    source: ScrubSource::Wheel,
                    origin: position,
                    target: step_target(position, delta, duration),
                    preview: position,
                    last_notch: Some(now),
                });
                // Glide from the current position instead of snapping.
                self.shown_fraction = fraction(position, duration);
                self.shown_velocity = 0.0;
                self.last_frame = Some(now);
                self.last_fraction = None;
                self.last_move = Some(now);
                true
            }
        }
    }

    /// Critically damped spring towards the target fraction: it starts from
    /// rest (ease-in), never overshoots and snaps once close.
    fn smooth(&mut self, target: f32, now: Instant, tau: f32) -> f32 {
        let Some(last) = self.last_frame else {
            self.shown_fraction = target;
            self.shown_velocity = 0.0;
            self.last_frame = Some(now);
            return target;
        };
        let dt = now
            .saturating_duration_since(last)
            .as_secs_f32()
            .clamp(0.0, 0.1);
        self.last_frame = Some(now);
        if dt <= 0.0 {
            return self.shown_fraction;
        }
        let omega = 1.0 / tau;
        let offset = self.shown_fraction - target;
        let velocity = self.shown_velocity;
        let decay = (-omega * dt).exp();
        let next_offset = (offset + (velocity + omega * offset) * dt) * decay;
        self.shown_velocity = (velocity - omega * (velocity + omega * offset) * dt) * decay;
        self.shown_fraction = target + next_offset;
        if next_offset.abs() < 0.0005 && self.shown_velocity.abs() < 0.05 {
            self.shown_fraction = target;
            self.shown_velocity = 0.0;
        }
        self.shown_fraction
    }

    /// Tick the active scrub. A drag follows the absolute cursor; a wheel
    /// scrub follows its accumulated target and ends after [`WHEEL_SETTLE`].
    pub fn update(
        &mut self,
        pointer: Option<Pos2>,
        geometry: TrackGeometry,
        duration: f64,
        now: Instant,
    ) -> Option<ScrubUpdate> {
        let source = self.scrub?.source;
        let target_fraction = match source {
            ScrubSource::Drag => {
                let cursor = self.cursor.update(pointer)?;
                let location = seek_pointer::locate(geometry, cursor.x, duration);
                self.scrub.as_mut()?.target = location.target;
                location.fraction
            }
            ScrubSource::Wheel => {
                self.cursor.update(pointer);
                fraction(self.scrub?.target, duration)
            }
        };

        let moved = match self.last_fraction {
            // Two pixels of real movement: hand jitter must not reset a hold.
            Some(last) => (last - target_fraction).abs() * geometry.width.max(1.0) > 2.0,
            None => true,
        };
        if moved {
            self.last_fraction = Some(target_fraction);
            self.last_move = Some(now);
        }
        let tau = if source == ScrubSource::Wheel {
            WHEEL_SPRING_TAU
        } else {
            THUMB_SPRING_TAU
        };
        let shown = self.smooth(target_fraction, now, tau);


        let released = source == ScrubSource::Wheel
            && self
                .scrub
                .and_then(|scrub| scrub.last_notch)
                .is_some_and(|last| now.saturating_duration_since(last) >= WHEEL_SETTLE);
        let mut snapped = false;
        if released {
            // Hand the exact target over; the app commits it now.
            self.shown_fraction = target_fraction;
            self.shown_velocity = 0.0;
            snapped = true;
        } else if source == ScrubSource::Drag
            && self
                .last_move
                .is_some_and(|last| now.saturating_duration_since(last) >= PREVIEW_SETTLE)
        {
            // The cursor stopped: snap the painted thumb too.
            self.shown_fraction = target_fraction;
            self.shown_velocity = 0.0;
            snapped = true;
        }

        let time = position_from_fraction(
            if snapped { target_fraction } else { shown },
            duration,
        );
        let scrub = self.scrub.as_mut()?;
        scrub.preview = time;
        Some(ScrubUpdate { time, released })
    }

    /// Release: the exact target of a finished scrub.
    pub fn finish(&mut self) -> Option<f64> {
        self.last_frame = None;
        self.scrub.take().map(|scrub| scrub.target)
    }

    /// Esc: drop the scrub and return the position to restore.
    pub fn cancel(&mut self) -> Option<f64> {
        self.last_frame = None;
        self.scrub.take().map(|scrub| scrub.origin)
    }
}

/// The preview position of one frame: the single value consumed by the
/// tooltip, the thumbnail and the seek overlay. Single source of truth for
/// "what time is being previewed".
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeekPreview {
    /// Time under the painted thumb (smoothed while dragging, exact on hover).
    pub time: f64,
}

/// Kind of seek a target needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeekKind {
    /// Fast keyframe seek (scrub preview while no storyboard is available).
    Fast,
    /// Exact seek (commits).
    Exact,
}

/// One in-flight seek plus the latest target; intermediate targets are
/// dropped so the engine queue cannot fill up (spec 4.3).
#[derive(Debug, Clone, Default)]
pub struct SeekQueue {
    pending: Option<(f64, SeekKind)>,
    /// Target sent and when: the next one waits for the engine to settle.
    in_flight: Option<((f64, SeekKind), Instant)>,
    last_emit: Option<Instant>,
}

/// A no-op seek may emit no playback-restart event: never wait longer.
const SEEK_SETTLE_FALLBACK: Duration = Duration::from_millis(250);

impl SeekQueue {
    /// Queue a seek of the given kind.
    pub fn request(&mut self, target: f64, kind: SeekKind) {
        self.pending = Some((target, kind));
    }

    /// Accumulate a relative step from the newest target (pending or running),
    /// falling back to `position`. Returns the new target. Repeated presses
    /// therefore add up even while a seek is still running.
    pub fn request_step(&mut self, position: f64, delta: f64, duration: f64) -> f64 {
        let base = self.target().unwrap_or(position);
        let target = step_target(base, delta, duration);
        self.request(target, SeekKind::Exact);
        target
    }

    /// Newest known target: pending, else the one already running, else None.
    /// Repeated key presses accumulate from this, not from the display.
    pub fn target(&self) -> Option<f64> {
        self.pending
            .map(|(target, _)| target)
            .or(self.in_flight.map(|((target, _), _)| target))
    }

    pub fn cancel(&mut self) {
        self.pending = None;
        self.in_flight = None;
    }

    /// The next seek to send: at most one in flight. `seeking` is mpv's state
    /// (true until the new frame is ready); the fallback covers seeks that
    /// emit no restart event.
    pub fn poll(
        &mut self,
        seeking: bool,
        now: Instant,
        throttle: Duration,
    ) -> Option<(f64, SeekKind)> {
        if let Some(((_, _), sent)) = self.in_flight {
            if seeking && now.duration_since(sent) < SEEK_SETTLE_FALLBACK {
                return None;
            }
            self.in_flight = None;
        }
        let (target, kind) = self.pending?;
        if should_emit(self.last_emit, now, throttle) {
            self.pending = None;
            self.last_emit = Some(now);
            self.in_flight = Some(((target, kind), now));
            Some((target, kind))
        } else {
            None
        }
    }
}

/// Everything the extended widget reads this frame.
pub struct SeekBarInput<'a> {
    pub position: f64,
    pub duration: f64,
    pub ab: Option<AbLoop>,
    pub chapters: &'a [ChapterMark],
    pub config: SeekBarConfig,
    /// Known duration and a seekable file.
    pub enabled: bool,
    /// Why the bar is disabled (shown as a tooltip).
    pub disabled_hint: Option<&'a str>,
    /// Show the remaining time instead of the elapsed time.
    pub show_remaining: bool,
    /// Thumbnail to show in the tooltip, with its time and tolerance.
    pub preview_image: Option<TooltipImage<'a>>,
    /// Rect of the video display surface: the tooltip is a 1:5 miniature of
    /// it (so portrait video keeps its side bars).
    pub video_rect: Option<egui::Rect>,
    /// Bottom edge of the tooltip (10 px above the control panel when known).
    pub tooltip_bottom: Option<f32>,
    pub now: Instant,
}

/// What the user did on the bar this frame.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct SeekBarOutput {
    /// Time under the painted thumb (the overlay/commit preview).
    pub preview: Option<SeekPreview>,
    /// Time under the pointer (the tooltip thumbnail). Equal to `preview`
    /// while dragging; different while wheeling (tooltip = cursor).
    pub cursor_time: Option<f64>,
    /// Exact seek (click, release, wheel settle).
    pub commit: Option<f64>,
    /// Scrub cancelled with Esc: seek back to this position.
    pub cancel_restore: Option<f64>,
    /// The time label was clicked.
    pub toggle_remaining: bool,
    /// A pointer drag just began: the app pauses and remembers the play state.
    pub drag_started: bool,
    /// A wheel scrub just began: same pause bookkeeping as a drag.
    pub wheel_started: bool,
    /// The exact seek comes from releasing a drag.
    pub drag_released: bool,
    /// The exact seek comes from a wheel scrub going idle.
    pub wheel_released: bool,
    /// Id of the track widget (the control panel's focus target).
    pub track_id: Option<egui::Id>,
}

/// A thumbnail the tooltip shows, with the time it represents. `current` says
/// whether it still matches the cursor: a stale image is displayed (no
/// blinking) but a click falls back to the cursor instead of its time.
#[derive(Clone, Copy)]
pub struct TooltipImage<'a> {
    pub time: f64,
    pub current: bool,
    pub texture: &'a egui::TextureHandle,
}

/// Visual parameters of one track paint.
struct TrackStyle<'a> {
    visuals: &'a egui::Visuals,
    enabled: bool,
    height: f32,
    /// Gray span between the playback position at drag start and the painted
    /// scrub position (the YouTube-style shadow).
    shadow: Option<(f32, f32)>,
}

fn paint_seek_track(
    painter: &egui::Painter,
    rect: Rect,
    value: f32,
    style: TrackStyle<'_>,
    input: &SeekBarInput<'_>,
) {
    let TrackStyle {
        visuals,
        enabled,
        height,
        shadow,
    } = style;
    let ab = input.ab;
    let chapters = input.chapters;
    let duration = input.duration;
    let height = height.clamp(2.0, rect.height());
    let y = rect.center().y - height / 2.0..=rect.center().y + height / 2.0;
    let track = Rect::from_x_y_ranges(rect.x_range(), y.clone());
    painter.rect_filled(track, height / 2.0, Color32::from_gray(if enabled { 60 } else { 45 }));

    if let Some(ab) = ab {
        if let Some((a, b)) = ab_region(ab, duration) {
            let region = Rect::from_x_y_ranges(
                rect.min.x + rect.width() * a..=rect.min.x + rect.width() * b,
                y.clone(),
            );
            painter.rect_filled(region, 0.0, Color32::from_rgba_unmultiplied(255, 235, 59, 48));
        }
        let (a, b) = ab_markers(ab, duration);
        for mark in [a, b].into_iter().flatten() {
            let x = rect.min.x + rect.width() * mark;
            painter.line_segment(
                [
                    Pos2::new(x, rect.min.y),
                    Pos2::new(x, rect.max.y),
                ],
                Stroke::new(2.0, Color32::YELLOW),
            );
        }
    }

    let elapsed = Rect::from_x_y_ranges(
        rect.min.x..=rect.min.x + rect.width() * value.clamp(0.0, 1.0),
        y,
    );
    painter.rect_filled(
        elapsed,
        height / 2.0,
        if enabled {
            visuals.selection.bg_fill
        } else {
            Color32::from_gray(75)
        },
    );

    // Shadow of the position playback was at when the scrub began: seeking
    // back from 04:00 to 03:00 leaves a gray 03:00..04:00 segment.
    if let Some((from, to)) = shadow {
        let (from, to) = (from.min(to), from.max(to));
        if to - from > f32::EPSILON {
            let shadow_rect = Rect::from_x_y_ranges(
                rect.min.x + rect.width() * from..=rect.min.x + rect.width() * to,
                track.y_range(),
            );
            painter.rect_filled(
                shadow_rect,
                height / 2.0,
                Color32::from_rgba_unmultiplied(170, 170, 170, 110),
            );
        }
    }

    let fractions: Vec<f32> = chapters
        .iter()
        .map(|chapter| fraction(chapter.time, duration))
        .collect();
    for marker in group_markers(&fractions, rect.width(), CHAPTER_MERGE_PX) {
        let x = rect.min.x + rect.width() * marker;
        painter.line_segment(
            [
                Pos2::new(x, rect.center().y - 7.0),
                Pos2::new(x, rect.center().y + 7.0),
            ],
            Stroke::new(1.0, visuals.weak_text_color()),
        );
    }
}

/// Floating time (and chapter) tooltip anchored to the thumb. It lives in its
/// own tooltip layer so the control panel cannot clip it, and its labels are
/// laid out horizontally (short strings never wrap).
/// Everything the floating seek tooltip needs for one frame.
struct SeekTooltip<'a> {
    anchor: Pos2,
    time: f64,
    chapters: &'a [ChapterMark],
    thumbnail: Option<&'a egui::TextureHandle>,
    video_rect: Option<egui::Rect>,
    /// Bottom edge of the tooltip.
    bottom: f32,
    accent: Color32,
}

/// Shadow of the thumbnail tooltip, matching Muffin's focused window shadow:
/// `MetaShadowParams { radius: 10, top_fade: -1, x_offset: 0, y_offset: 3,
/// opacity: 128 }` (Muffin 6.8.7, `meta-shadow-factory.c`). egui's `blur` is
/// the penumbra width, the closest equivalent to Muffin's Gaussian radius.
pub fn thumbnail_shadow() -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, 3],
        blur: 10,
        spread: 0,
        color: Color32::from_black_alpha(128),
    }
}

/// Golden-ratio corner radius: a small fraction of the short side
/// (`phi^-6` ≈ 5.6 %) so the rounding stays subtle and balanced at any size,
/// clamped to half the short side.
pub fn golden_radius(size: Vec2) -> f32 {
    let phi = std::f32::consts::GOLDEN_RATIO;
    let short = size.x.min(size.y).max(0.0);
    (short * phi.powi(-6)).clamp(0.0, short / 2.0)
}

/// Tooltip size budget: a 1:5 miniature of the video surface, centered on
/// `anchor_x`, with its bottom edge at `bottom`, kept inside `screen`.
pub fn tooltip_rect(video_rect: Rect, anchor_x: f32, bottom: f32, screen: Rect) -> Rect {
    let size = (video_rect.size() / 5.0).max(egui::vec2(48.0, 27.0));
    let min_x = screen.left() + 4.0;
    let max_x = (screen.right() - size.x - 4.0).max(min_x);
    let x = (anchor_x - size.x / 2.0).clamp(min_x, max_x);
    Rect::from_min_size(Pos2::new(x, bottom - size.y), size)
}

/// Frame of the tooltip thumbnail: as large as the 1:5 surface budget allows,
/// but hugging the image aspect (no black bars), centered on `anchor_x` with
/// its bottom edge at `bottom`, kept inside `screen`.
pub fn tooltip_image_rect(
    video_rect: Rect,
    anchor_x: f32,
    bottom: f32,
    screen: Rect,
    image_size: Vec2,
) -> Rect {
    let budget = tooltip_rect(video_rect, anchor_x, bottom, screen);
    let size = crate::ui::video_surface::fit_contain(
        Rect::from_min_size(Pos2::ZERO, budget.size()),
        image_size,
    )
    .size();
    Rect::from_min_size(
        Pos2::new(budget.center().x - size.x / 2.0, bottom - size.y),
        size,
    )
}

fn show_seek_tooltip(ctx: &egui::Context, tooltip: SeekTooltip<'_>) {
    let SeekTooltip {
        anchor,
        time,
        chapters,
        thumbnail,
        video_rect,
        bottom,
        accent,
    } = tooltip;
    let time_text = format_time_fixed(time);
    let chapter = chapter_at(chapters, time).filter(|chapter| !chapter.title.is_empty());
    let label = match chapter {
        Some(chapter) => format!("{time_text}  {}", chapter.title),
        None => time_text,
    };
    let screen = ctx.content_rect();
    // A layer painter draws immediately in the tooltip layer: no widget, no
    // default tooltip delay.
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::new("seek-bar-tooltip"),
    ));
    let Some(texture) = thumbnail else {
        // No image yet: only the time, never an empty frame (spec 4.4).
        let font = egui::FontId::monospace(12.0);
        let galley = ctx.fonts_mut(|fonts| {
            fonts.layout_no_wrap(label.clone(), font.clone(), Color32::WHITE)
        });
        let size = galley.size() + egui::vec2(12.0, 6.0);
        let min_x = screen.left() + 4.0;
        let max_x = (screen.right() - size.x - 4.0).max(min_x);
        let x = (anchor.x - size.x / 2.0).clamp(min_x, max_x);
        let rect = Rect::from_min_size(Pos2::new(x, bottom - size.y), size);
        painter.rect_filled(rect, 4.0, Color32::from_black_alpha(210));
        painter.galley(rect.min + egui::vec2(6.0, 3.0), galley, Color32::WHITE);
        return;
    };
    // The frame hugs the image: the 1:5 miniature of the video display
    // surface only sets the size budget, so the thumbnail stays proportional
    // to the video area while never showing black bars.
    let surface = video_rect.unwrap_or(screen);
    let rect = tooltip_image_rect(surface, anchor.x, bottom, screen, texture.size_vec2());
    // The image itself is rounded; the radius is a small golden-ratio
    // fraction of its size.
    let radius = golden_radius(rect.size()).round();
    // Drop shadow behind the image, from Muffin's focused window shadow
    // (MetaShadowParams: radius 10, y offset 3, opacity 128), which is the
    // Cinnamon look the user asked for.
    painter.add(thumbnail_shadow().as_shape(rect, egui::CornerRadius::same(radius as u8)));
    painter.add(
        egui::epaint::RectShape::filled(
            rect,
            egui::CornerRadius::same(radius as u8),
            Color32::WHITE,
        )
        .with_texture(
            texture.id(),
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        ),
    );
    // 1 px border in the active theme accent (same as the seek fill).
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, accent),
        egui::StrokeKind::Inside,
    );
    // Time (and chapter) over the image, bottom-left.
    let font = egui::FontId::monospace(12.0);
    let galley = painter.layout_no_wrap(label, font, Color32::WHITE);
    // Time chip centered on the bottom edge of the thumbnail frame.
    let text_pos = Pos2::new(
        rect.center().x - galley.size().x / 2.0,
        rect.bottom() - galley.size().y - 6.0,
    );
    painter.rect_filled(
        Rect::from_min_size(text_pos, galley.size()).expand2(egui::vec2(4.0, 2.0)),
        0.0,
        Color32::from_black_alpha(180),
    );
    painter.galley(text_pos, galley, Color32::WHITE);
}

/// Draw the spec-compliant seek bar plus its time labels. Returns what the
/// user did; the caller owns seeking, throttling and pending targets.
pub fn seek_bar_ui_ex(
    ui: &mut egui::Ui,
    state: &mut SeekBarState,
    input: SeekBarInput<'_>,
) -> SeekBarOutput {
    let mut output = SeekBarOutput::default();
    let duration = if input.duration.is_finite() && input.duration > 0.0 {
        input.duration
    } else {
        0.0
    };
    let known = duration > 0.0;
    let enabled = input.enabled && known;
    let visuals = ui.visuals().clone();

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let font = egui::FontId::monospace(12.0);
        let text_color = visuals.text_color();
        // Reserve the widest label so the track never shifts.
        let label_width = ui
            .painter()
            .layout_no_wrap("-00:00:00".to_owned(), font.clone(), text_color)
            .size()
            .x
            + 2.0;
        let total_text = if known {
            format_time_fixed(duration)
        } else {
            "--:--".to_string()
        };
        let total_width = ui
            .painter()
            .layout_no_wrap(total_text.clone(), font.clone(), text_color)
            .size()
            .x;
        let current_text = if input.show_remaining && known {
            format_remaining(input.position, duration)
        } else {
            format_time_fixed(input.position)
        };

        let label_sense = if known {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        };
        let (current_rect, current_response) =
            ui.allocate_exact_size(egui::vec2(label_width, HIT_HEIGHT), label_sense);
        ui.painter().text(
            current_rect.left_center(),
            egui::Align2::LEFT_CENTER,
            &current_text,
            font.clone(),
            text_color,
        );
        if current_response.clicked() {
            output.toggle_remaining = true;
        }
        if known {
            current_response.on_hover_text("Click to switch elapsed/remaining");
        }

        let track_width =
            (ui.available_width() - total_width - ui.spacing().item_spacing.x).max(1.0);
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(track_width, HIT_HEIGHT),
            if enabled {
                egui::Sense::click_and_drag()
            } else {
                egui::Sense::hover()
            },
        );
        state.track_rect = Some(rect);
        output.track_id = Some(response.id);

        if enabled {
            let pointer = response
                .interact_pointer_pos()
                .or_else(|| ui.input(|i| i.pointer.latest_pos()));
            if response.clicked() {
                if let Some(pos) = pointer {
                    // Commit to what the tooltip showed: an image that is still
                    // current decides the time, the cursor is the fallback.
                    let cursor = target_from_pointer(pos.x, rect, duration);
                    let target = input
                        .preview_image
                        .filter(|image| image.current)
                        .map(|image| image.time)
                        .unwrap_or(cursor);
                    output.commit = Some(clamp_seek_target(target, duration));
                }
            }
            if response.drag_started() {
                let origin = state.preview().unwrap_or(input.position);
                state.begin(origin);
                output.drag_started = true;
                response.request_focus();
            }
            if response.dragged() && !state.is_dragging() {
                // A press that became a drag without a start frame.
                state.begin(input.position);
            }
            if response.hovered() {
                let notches = crate::ui::wheel::notches(ui, response.id);
                if notches != 0 {
                    let delta = f64::from(notches) * input.config.wheel_step;
                    let started = !state.is_scrubbing();
                    if state.wheel_notch(input.position, duration, delta, input.now) && started {
                        output.wheel_started = true;
                    }
                }
            }
            if state.is_scrubbing() {
                // Keep frames coming so the spring glides even without events.
                ui.ctx().request_repaint();
                let geometry = TrackGeometry::from_rect(rect);
                if let Some(update) = state.update(pointer, geometry, duration, input.now) {
                    output.preview = Some(SeekPreview { time: update.time });
                    if update.released {
                        output.wheel_released = true;
                        output.commit = Some(clamp_seek_target(
                            state.finish().unwrap_or(update.time),
                            duration,
                        ));
                    }
                }
            }
            if state.is_scrubbing()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                output.cancel_restore = state.cancel();
            }
            if response.drag_stopped() {
                if let Some(target) = state.finish() {
                    output.commit = Some(clamp_seek_target(target, duration));
                    output.drag_released = true;
                }
            }
            if response.has_focus() && !state.is_dragging() {
                let pressed = |ui: &mut egui::Ui, key: egui::Key| {
                    ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key))
                };
                if pressed(ui, egui::Key::ArrowUp) {
                    output.commit = Some(step_target(input.position, input.config.page_step, duration));
                } else if pressed(ui, egui::Key::ArrowDown) {
                    output.commit = Some(step_target(input.position, -input.config.page_step, duration));
                } else {
                    let digits = [
                        (0, egui::Key::Num0),
                        (1, egui::Key::Num1),
                        (2, egui::Key::Num2),
                        (3, egui::Key::Num3),
                        (4, egui::Key::Num4),
                        (5, egui::Key::Num5),
                        (6, egui::Key::Num6),
                        (7, egui::Key::Num7),
                        (8, egui::Key::Num8),
                        (9, egui::Key::Num9),
                    ];
                    for (digit, key) in digits {
                        if pressed(ui, key) {
                            output.commit = percent_target(digit, duration);
                            break;
                        }
                    }
                }
            }
            if response.clicked() || response.drag_started() {
                response.request_focus();
            }
        }

        let hovered_or_scrubbing = response.hovered() || state.is_scrubbing();
        let track_height = if hovered_or_scrubbing {
            input.config.track_hover_height
        } else {
            input.config.track_height
        };
        let geometry = TrackGeometry::from_rect(rect);
        let value = if state.is_scrubbing() {
            state
                .shown()
                .unwrap_or_else(|| fraction(input.position, duration))
        } else {
            fraction(input.position, duration)
        };
        let shadow = state
            .origin()
            .map(|origin| (fraction(origin, duration), value));
        paint_seek_track(
            ui.painter(),
            rect,
            value,
            TrackStyle {
                visuals: &visuals,
                enabled,
                height: track_height,
                shadow,
            },
            &input,
        );
        if enabled {
            let radius = if hovered_or_scrubbing {
                THUMB_RADIUS_ACTIVE
            } else {
                THUMB_RADIUS
            };
            ui.painter().circle_filled(
                Pos2::new(rect.min.x + rect.width() * value, rect.center().y),
                radius,
                Color32::WHITE,
            );
        }
        response.widget_info(|| {
            egui::WidgetInfo::slider(
                enabled,
                f64::from(value),
                format!(
                    "{} / {}",
                    format_time_fixed(input.position),
                    format_time_fixed(duration)
                ),
            )
        });
        if enabled {
            let seeking = response.hovered() || state.is_dragging();
            let tooltip = if state.is_dragging() {
                // Follow the painted thumb, not the raw cursor, so the label
                // glides with the circle.
                Some((
                    geometry.x_at(value),
                    position_from_fraction(value, duration),
                ))
            } else {
                response
                    .hover_pos()
                    .map(|pos| (pos.x, target_from_pointer(pos.x, rect, duration)))
            };
            if seeking {
                if let Some((x, time)) = tooltip {
                    // Hover previews only inform the tooltip/thumbnail; the
                    // video is never seeked just because the pointer is over
                    // the bar. While a scrub runs, its update owns `preview`.
                    // On the release frame the scrub has just ended, so it
                    // must keep owning it: otherwise the hover time would
                    // replace the wheel target the commit is based on.
                    if !state.is_scrubbing()
                        && !output.drag_released
                        && !output.wheel_released
                    {
                        output.preview = Some(SeekPreview { time });
                    }
                    // Only a current image is shown, and its time is what the
                    // label claims: what you see is what a click gets.
                    let image = input.preview_image;
                    let label_time = image.map(|image| image.time).unwrap_or(time);
                    // The app tracks the real pointer time (to request the
                    // image under it) - never the image's own time, which
                    // would pin the preview to the first image forever.
                    output.cursor_time = Some(time);
                    show_seek_tooltip(
                        ui.ctx(),
                        SeekTooltip {
                            anchor: Pos2::new(x, rect.top()),
                            time: label_time,
                            chapters: input.chapters,
                            thumbnail: image.map(|image| image.texture),
                            video_rect: input.video_rect,
                            bottom: input.tooltip_bottom.unwrap_or(rect.top() - 4.0),
                            accent: visuals.selection.bg_fill,
                        },
                    );
                }
            }
        } else if let Some(hint) = input.disabled_hint {
            response.on_hover_text(hint);
        }

        let (total_rect, _) = ui.allocate_exact_size(
            egui::vec2(total_width, HIT_HEIGHT),
            egui::Sense::hover(),
        );
        ui.painter().text(
            total_rect.right_center(),
            egui::Align2::RIGHT_CENTER,
            &total_text,
            font,
            text_color,
        );
    });

    output
}

#[cfg(test)]
#[path = "../tests/ui/seek_bar.rs"]
mod tests;
