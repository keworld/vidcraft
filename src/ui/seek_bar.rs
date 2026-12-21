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

/// A seek request from the seek bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeekRequest {
    /// Target position in seconds.
    pub target: f64,
    /// Wheel requests apply at once; drags are throttled by the caller.
    pub immediate: bool,
}

/// Target after `notches` wheel notches over the bar (positive = forward).
pub fn wheel_target(position: f64, duration: f64, step: f64, notches: i32) -> f64 {
    (position + notches as f64 * step).clamp(0.0, duration.max(0.0))
}

/// Draw the seek bar; returns a seek request when dragged, clicked or
/// wheel-scrolled (`wheel_step` seconds per notch). The groove and handle
/// preview the target while the pointer is used.
pub fn seek_bar_ui(
    ui: &mut egui::Ui,
    position: f64,
    duration: f64,
    ab: Option<AbLoop>,
    wheel_step: f64,
) -> Option<SeekRequest> {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), 26.0),
        egui::Sense::click_and_drag(),
    );
    let mut value = fraction(position, duration);
    let mut request = None;
    if response.dragged() || response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            value = ((pos.x - rect.min.x) / rect.width()).clamp(0.0, 1.0);
            request = Some(SeekRequest {
                target: position_from_fraction(value, duration),
                immediate: false,
            });
        }
    } else if response.hovered() {
        let notches = crate::ui::wheel::notches(ui, response.id);
        if notches != 0 && duration > 0.0 {
            let target = wheel_target(position, duration, wheel_step, notches);
            value = fraction(target, duration);
            request = Some(SeekRequest {
                target,
                immediate: true,
            });
        }
    }

    let painter = ui.painter();
    paint_groove(painter, rect, value);
    let handle_x = rect.min.x + rect.width() * value;
    painter.circle_filled(Pos2::new(handle_x, rect.center().y), 6.0, Color32::WHITE);
    if let Some(ab) = ab {
        let (a, b) = ab_markers(ab, duration);
        for mark in [a, b].into_iter().flatten() {
            let x = rect.min.x + rect.width() * mark;
            painter.line_segment(
                [Pos2::new(x, rect.min.y), Pos2::new(x, rect.max.y)],
                Stroke::new(2.0, Color32::YELLOW),
            );
        }
    }
    if response.hovered() {
        if let Some(pos) = response.interact_pointer_pos() {
            let target = position_from_fraction((pos.x - rect.min.x) / rect.width(), duration);
            painter.text(
                Pos2::new(pos.x, rect.min.y - 4.0),
                egui::Align2::CENTER_BOTTOM,
                format_time(target),
                egui::TextStyle::Small.resolve(ui.style()),
                Color32::WHITE,
            );
        }
    }
    request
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

    /// Last known cursor x, kept even when the pointer leaves the window.
    pub fn cursor_x(&self) -> Option<f32> {
        self.cursor.last().map(|cursor| cursor.x)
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
mod tests {
    use super::*;

    #[test]
    fn fraction_math() {
        assert_eq!(fraction(0.0, 10.0), 0.0);
        assert_eq!(fraction(5.0, 10.0), 0.5);
        assert_eq!(fraction(20.0, 10.0), 1.0);
        assert_eq!(fraction(5.0, 0.0), 0.0);
        assert_eq!(fraction(f64::NAN, 10.0), 0.0);
    }

    #[test]
    fn fraction_roundtrip() {
        for seconds in [0.0, 1.5, 42.0, 1234.5] {
            let duration = 1800.0;
            let f = fraction(seconds, duration);
            assert!((position_from_fraction(f, duration) - seconds).abs() < 0.01);
        }
    }

    #[test]
    fn time_formatting() {
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(65.0), "1:05");
        assert_eq!(format_time(3661.0), "1:01:01");
        assert_eq!(format_time(f64::NAN), "0:00");
    }

    #[test]
    fn drag_throttle() {
        let now = Instant::now();
        assert!(should_emit(None, now, Duration::from_millis(250)));
        assert!(!should_emit(Some(now), now + Duration::from_millis(100), Duration::from_millis(250)));
        assert!(should_emit(Some(now), now + Duration::from_millis(250), Duration::from_millis(250)));
    }

    #[test]
    fn wheel_moves_by_step_and_clamps() {
        assert_eq!(wheel_target(10.0, 60.0, 10.0, 1), 20.0);
        assert_eq!(wheel_target(10.0, 60.0, 10.0, -1), 0.0);
        assert_eq!(wheel_target(55.0, 60.0, 10.0, 1), 60.0);
        assert_eq!(wheel_target(10.0, 60.0, 10.0, 0), 10.0);
    }

    #[test]
    fn ab_markers_math() {
        // A alone shows one marker; B adds the second.
        let (a, b) = ab_markers(AbLoop { a: 2.0, b: None }, 10.0);
        assert_eq!((a, b), (Some(0.2), None));
        let (a, b) = ab_markers(AbLoop { a: 2.0, b: Some(8.0) }, 10.0);
        assert_eq!((a, b), (Some(0.2), Some(0.8)));
        // Invalid points are not drawn.
        let (a, b) = ab_markers(AbLoop { a: 8.0, b: Some(5.0) }, 10.0);
        assert_eq!((a, b), (Some(0.8), None));
        assert_eq!(ab_markers(AbLoop { a: 2.0, b: Some(8.0) }, 0.0), (None, None));
    }

    #[test]
    fn fixed_time_formatting_is_zero_padded_and_stable() {
        assert_eq!(format_time_fixed(0.0), "00:00");
        assert_eq!(format_time_fixed(9.9), "00:09");
        assert_eq!(format_time_fixed(65.0), "01:05");
        assert_eq!(format_time_fixed(3599.0), "59:59");
        assert_eq!(format_time_fixed(3661.0), "1:01:01");
        assert_eq!(format_time_fixed(-1.0), "00:00");
        assert_eq!(format_time_fixed(f64::NAN), "00:00");
        // The label keeps its width between the two forms.
        assert_eq!(format_time_fixed(59.5).len(), format_time_fixed(60.0).len());
        assert_eq!(format_remaining(10.0, 60.0), "-00:50");
        assert_eq!(format_remaining(70.0, 60.0), "-00:00");
    }

    #[test]
    fn pointer_mapping_is_clamped_and_one_pixel_tolerant() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 26.0));
        // Middle of the bar -> 50 % of a 100 s file, within one frame/one px.
        let middle = target_from_pointer(500.0, rect, 100.0);
        assert!((middle - 50.0).abs() <= 100.0 / 1000.0);
        let one_px = target_from_pointer(501.0, rect, 100.0);
        assert!((one_px - middle).abs() <= 0.1 + f64::EPSILON);
        // Out-of-bounds pointers clamp to the ends.
        assert_eq!(target_from_pointer(-50.0, rect, 100.0), 0.0);
        assert_eq!(target_from_pointer(2000.0, rect, 100.0), 100.0);
        assert_eq!(pointer_fraction(500.0, 0.0, 0.0), 0.0);
    }

    #[test]
    fn thumb_position_survives_a_resize() {
        // The same time maps to the same fraction at any track width.
        let narrow = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 26.0));
        let wide = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 26.0));
        let at = |rect: Rect, seconds: f64| fraction(seconds, 300.0) * rect.width();
        assert_eq!(at(narrow, 150.0), 100.0);
        assert_eq!(at(wide, 150.0), 600.0);
        assert_eq!(
            target_from_pointer(600.0, wide, 300.0),
            target_from_pointer(100.0, narrow, 300.0)
        );
    }

    #[test]
    fn seeking_to_the_end_keeps_the_last_frame() {
        assert_eq!(clamp_seek_target(60.0, 60.0), 60.0 - END_GUARD_SECONDS);
        assert_eq!(clamp_seek_target(100.0, 60.0), 60.0 - END_GUARD_SECONDS);
        assert_eq!(clamp_seek_target(10.0, 60.0), 10.0);
        assert_eq!(clamp_seek_target(-4.0, 60.0), 0.0);
        // Unknown duration: only the lower bound applies.
        assert_eq!(clamp_seek_target(10.0, 0.0), 10.0);
        assert_eq!(clamp_seek_target(f64::NAN, 60.0), 0.0);
    }

    #[test]
    fn five_quick_arrow_steps_advance_25_seconds() {
        let mut queue = SeekQueue::default();
        let mut last = 0.0;
        for _ in 0..5 {
            last = queue.request_step(0.0, 5.0, 1000.0);
        }
        assert_eq!(last, 25.0);
        assert_eq!(queue.target(), Some(25.0));
        // A running seek counts as the base too: the presses add up from it.
        let now = Instant::now();
        assert_eq!(queue.poll(false, now, Duration::ZERO), Some((25.0, SeekKind::Exact)));
        assert_eq!(queue.request_step(0.0, 5.0, 1000.0), 30.0);
    }

    #[test]
    fn seek_queue_keeps_one_target_and_drops_intermediates() {
        let mut queue = SeekQueue::default();
        let now = Instant::now();
        queue.request(5.0, SeekKind::Fast);
        assert_eq!(queue.poll(false, now, Duration::ZERO), Some((5.0, SeekKind::Fast)));
        queue.request(10.0, SeekKind::Exact);
        queue.request(15.0, SeekKind::Exact);
        assert_eq!(queue.target(), Some(15.0));
        // Still busy with 5 s: nothing is sent, the older 10 s is gone.
        assert_eq!(queue.poll(true, now, Duration::ZERO), None);
        // The engine settles (playback restart): the newest target goes.
        assert_eq!(
            queue.poll(false, now + Duration::from_millis(1), Duration::ZERO),
            Some((15.0, SeekKind::Exact))
        );
        // A seek that never reports a restart is released by the fallback.
        assert_eq!(queue.poll(true, now + Duration::from_millis(2), Duration::ZERO), None);
        queue.request(20.0, SeekKind::Fast);
        assert_eq!(
            queue.poll(true, now + Duration::from_millis(300), Duration::ZERO),
            Some((20.0, SeekKind::Fast))
        );
        queue.cancel();
        assert_eq!(queue.target(), None);
    }


    #[test]
    fn settled_preview_snaps_to_the_cursor() {
        let start = Instant::now();
        let mut state = SeekBarState::default();
        state.begin(0.0);
        state.update(
            Some(Pos2::new(400.0, 13.0)),
            geometry(),
            100.0,
            start,
        );
        // A jump is glided, not teleported.
        let jumped = state
            .update(
                Some(Pos2::new(800.0, 13.0)),
                geometry(),
                100.0,
                start + Duration::from_millis(16),
            )
            .unwrap();
        assert!(jumped.time > 40.0 && jumped.time < 80.0, "gliding: {}", jumped.time);
        // The cursor stops: after PREVIEW_SETTLE the thumb snaps exactly.
        let settled = state
            .update(
                Some(Pos2::new(800.0, 13.0)),
                geometry(),
                100.0,
                start + Duration::from_millis(16) + PREVIEW_SETTLE + Duration::from_millis(1),
            )
            .unwrap();
        assert!((settled.time - 80.0).abs() < 1e-3);
        assert_eq!(state.shown(), Some(0.8));
    }

    #[test]
    fn wheel_scrub_accumulates_and_releases_after_idle() {
        let start = Instant::now();
        let mut state = SeekBarState::default();
        // First notch starts the session from the current position.
        assert!(state.wheel_notch(10.0, 100.0, 5.0, start));
        assert!(state.is_scrubbing());
        assert!(!state.is_dragging());
        // Later notches accumulate from the session target, not the display.
        assert!(state.wheel_notch(10.0, 100.0, 5.0, start + Duration::from_millis(50)));
        let update = state
            .update(None, geometry(), 100.0, start + Duration::from_millis(100))
            .unwrap();
        assert!(!update.released);
        // Idle for WHEEL_SETTLE: the session is released for an exact commit.
        let update = state
            .update(
                None,
                geometry(),
                100.0,
                start + Duration::from_millis(50) + WHEEL_SETTLE + Duration::from_millis(1),
            )
            .unwrap();
        assert!(update.released);
        assert_eq!(state.finish(), Some(20.0));
        assert!(!state.is_scrubbing());
    }

    #[test]
    fn wheel_reversal_does_not_overshoot_its_target() {
        let start = Instant::now();
        let mut state = SeekBarState::default();
        state.wheel_notch(50.0, 100.0, 5.0, start);
        for i in 1..=5 {
            state.update(None, geometry(), 100.0, start + Duration::from_millis(16 * i));
        }
        // Reverse past the painted position: momentum must not carry it.
        state.wheel_notch(50.0, 100.0, -10.0, start + Duration::from_millis(80));
        for i in 6..=40 {
            state.update(None, geometry(), 100.0, start + Duration::from_millis(16 * i));
        }
        let shown = state.shown().unwrap();
        assert!(shown >= 0.45 - 1e-4, "overshot below the target: {shown}");
    }

    #[test]
    fn wheel_is_ignored_while_a_pointer_drag_owns_the_bar() {
        let start = Instant::now();
        let mut state = SeekBarState::default();
        state.begin(10.0);
        assert!(!state.wheel_notch(10.0, 100.0, 5.0, start));
        assert!(state.is_dragging());
    }

    fn geometry() -> TrackGeometry {
        TrackGeometry {
            left: 0.0,
            width: 1000.0,
        }
    }

    #[test]
    fn ten_second_drag_follows_the_cursor_and_stops_on_release() {
        let start = Instant::now();
        let mut state = SeekBarState::default();
        state.begin(10.0);
        assert!(state.is_dragging());
        assert_eq!(state.preview(), Some(10.0));
        let mut last = None;
        for i in 1..=100 {
            let now = start + Duration::from_millis(100 * i);
            let pointer = Some(Pos2::new(500.0 + i as f32, 13.0));
            last = state.update(pointer, geometry(), 100.0, now);
        }
        assert!(last.is_some(), "every drag frame publishes a preview");
        let target = state.finish().unwrap();
        // Absolute mapping: 600 px on a 1000 px track is exactly 60 s.
        assert!((target - 60.0).abs() < 1e-3);
        assert!(!state.is_dragging());
        // After release nothing is previewed anymore.
        assert_eq!(
            state.update(Some(Pos2::new(900.0, 13.0)), geometry(), 100.0, start),
            None
        );
    }

    #[test]
    fn drag_thumb_lands_on_the_cursor_fast_or_slow() {
        let start = Instant::now();
        let mut slow = SeekBarState::default();
        slow.begin(0.0);
        let mut fast = SeekBarState::default();
        fast.begin(0.0);
        for (i, x) in (200..=700).step_by(5).enumerate() {
            slow.update(
                Some(Pos2::new(x as f32, 13.0)),
                geometry(),
                100.0,
                start + Duration::from_millis(16 * i as u64),
            );
        }
        fast.update(
            Some(Pos2::new(700.0, 13.0)),
            geometry(),
            100.0,
            start,
        );
        // Hold the cursor still: both converge to the same absolute x.
        for i in 0..10 {
            let now = start + Duration::from_millis(2000 + 16 * i);
            slow.update(Some(Pos2::new(700.0, 13.0)), geometry(), 100.0, now);
            fast.update(Some(Pos2::new(700.0, 13.0)), geometry(), 100.0, now);
        }
        assert_eq!(slow.shown(), fast.shown());
        assert!((slow.shown().unwrap() - 0.7).abs() < 1e-6);
    }

    #[test]
    fn preview_time_is_the_single_value_for_seek_and_tooltip() {
        let start = Instant::now();
        let mut state = SeekBarState::default();
        state.begin(0.0);
        // While moving, the seek target is exactly the painted thumb time.
        let moving = state
            .update(
                Some(Pos2::new(500.0, 13.0)),
                geometry(),
                100.0,
                start,
            )
            .unwrap();
        let painted = position_from_fraction(state.shown().unwrap(), 100.0);
        assert!((moving.time - painted).abs() < 1e-4);
        // Once settled, both snap to the absolute cursor target.
        let settled = state
            .update(
                Some(Pos2::new(500.0, 13.0)),
                geometry(),
                100.0,
                start + PREVIEW_SETTLE + Duration::from_millis(1),
            )
            .unwrap();
        assert_eq!(settled.time, 50.0);
        assert_eq!(state.shown().unwrap(), 0.5);
    }

    #[test]
    fn drag_keeps_the_last_cursor_when_it_leaves_the_window() {
        let now = Instant::now();
        let mut state = SeekBarState::default();
        state.begin(0.0);
        state.update(
            Some(Pos2::new(700.0, 13.0)),
            geometry(),
            100.0,
            now,
        );
        // Pointer disappears (outside the window): the thumb stays put.
        state.update(None, geometry(), 100.0, now);
        assert!((state.preview().unwrap() - 70.0).abs() < 1e-3);
        assert_eq!(state.cursor_x(), Some(700.0));
    }

    #[test]
    fn escape_cancels_the_drag_back_to_its_origin() {
        let mut state = SeekBarState::default();
        state.begin(42.0);
        let _ = state.update(
            Some(Pos2::new(600.0, 13.0)),
            geometry(),
            100.0,
            Instant::now(),
        );
        assert_ne!(state.preview(), Some(42.0));
        assert_eq!(state.cancel(), Some(42.0));
        assert!(!state.is_dragging());
        assert_eq!(state.finish(), None);
    }

    #[test]
    fn thumb_glides_to_the_cursor_without_teleporting() {
        let start = Instant::now();
        let mut state = SeekBarState::default();
        state.begin(0.0);
        // First frame snaps.
        state.update(
            Some(Pos2::new(500.0, 13.0)),
            geometry(),
            100.0,
            start,
        );
        assert!((state.shown().unwrap() - 0.5).abs() < 1e-6);
        // A jump to 900 px is seen sliding: a few frames later it is on its
        // way, neither stuck nor teleported, and it never overshoots.
        let mut previous = state.shown().unwrap();
        let mut early = None;
        for i in 1..=90 {
            let now = start + Duration::from_millis(16 * i);
            state.update(
                Some(Pos2::new(900.0, 13.0)),
                geometry(),
                100.0,
                now,
            );
            let shown = state.shown().unwrap();
            assert!(shown >= previous, "the thumb must not jump back");
            assert!(shown <= 0.9 + f32::EPSILON, "no overshoot: {shown}");
            if i == 5 {
                early = Some(shown);
            }
            previous = shown;
        }
        let early = early.unwrap();
        assert!(early > 0.5 && early < 0.9, "the thumb glides: {early}");
        // Once the cursor stops it settles exactly on the cursor x.
        assert!((state.shown().unwrap() - 0.9).abs() < 1e-6);
    }

    #[test]
    fn chapter_markers_merge_below_four_pixels() {
        // On a 1000 px bar 0.002 is 2 px apart, 0.01 is 10 px.
        let merged = group_markers(&[0.10, 0.102, 0.104, 0.20], 1000.0, 4.0);
        assert_eq!(merged, vec![0.10, 0.20]);
        let kept = group_markers(&[0.10, 0.12], 1000.0, 4.0);
        assert_eq!(kept, vec![0.10, 0.12]);
        assert!(group_markers(&[], 1000.0, 4.0).is_empty());
    }

    #[test]
    fn chapter_lookup_and_percent_jumps() {
        let chapters = vec![
            ChapterMark { time: 0.0, title: "Intro".into() },
            ChapterMark { time: 30.0, title: "Main".into() },
        ];
        assert_eq!(chapter_at(&chapters, 12.0).map(|c| c.title.as_str()), Some("Intro"));
        assert_eq!(chapter_at(&chapters, 45.0).map(|c| c.title.as_str()), Some("Main"));
        assert_eq!(percent_target(0, 100.0), Some(0.0));
        assert_eq!(percent_target(5, 100.0), Some(50.0));
        assert_eq!(percent_target(9, 100.0), Some(90.0));
        assert_eq!(percent_target(9, 0.0), None);
        assert_eq!(percent_target(10, 100.0), None);
    }

    fn drive(
        ctx: &egui::Context,
        state: &mut SeekBarState,
        events: Vec<egui::Event>,
        duration: f64,
    ) -> SeekBarOutput {
        drive_with(ctx, state, events, duration, None)
    }

    fn drive_with(
        ctx: &egui::Context,
        state: &mut SeekBarState,
        events: Vec<egui::Event>,
        duration: f64,
        preview_image: Option<TooltipImage<'_>>,
    ) -> SeekBarOutput {
        drive_at(ctx, state, events, duration, preview_image, Instant::now())
    }

    fn drive_at(
        ctx: &egui::Context,
        state: &mut SeekBarState,
        events: Vec<egui::Event>,
        duration: f64,
        preview_image: Option<TooltipImage<'_>>,
        now: Instant,
    ) -> SeekBarOutput {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 200.0))),
            events,
            ..egui::RawInput::default()
        };
        let mut output = SeekBarOutput::default();
        let mut full = ctx.run_ui(raw, |ui| {
            output = seek_bar_ui_ex(
                ui,
                state,
                SeekBarInput {
                    position: 0.0,
                    duration,
                    ab: None,
                    chapters: &[],
                    config: SeekBarConfig::default(),
                    enabled: true,
                    disabled_hint: None,
                    show_remaining: false,
                    preview_image,
                    video_rect: None,
                    tooltip_bottom: None,
                    now,
                },
            );
        });
        full.textures_delta.clear();
        output
    }

    fn button(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn track_rect_is_recorded_for_the_app_hover_lookup() {
        let ctx = egui::Context::default();
        let mut state = SeekBarState::default();
        assert_eq!(state.track_rect(), None);
        let _ = drive(&ctx, &mut state, Vec::new(), 100.0);
        let rect = state.track_rect().expect("track rect recorded");
        assert!(rect.width() > 0.0 && rect.height() > 0.0);
        // The app turns a pointer x over this rect into the same time the bar uses.
        let t = target_from_pointer(rect.center().x, rect, 100.0);
        assert!((t - 50.0).abs() < 1.0, "center of the track is mid-video: {t}");
    }

    #[test]
    fn widget_click_commits_exact_and_stops_after_release() {
        let ctx = egui::Context::default();
        let mut state = SeekBarState::default();
        let at = |x: f32| Pos2::new(x, 13.0);
        drive(&ctx, &mut state, vec![], 100.0);
        drive(&ctx, &mut state, vec![egui::Event::PointerMoved(at(600.0)), button(at(600.0), true)], 100.0);
        let output = drive(&ctx, &mut state, vec![button(at(600.0), false)], 100.0);
        let target = output.commit.expect("a click commits an exact seek");
        assert!(target > 50.0 && target <= 100.0, "target = {target}");
        // No further seek after the release (hover may still show a tooltip).
        let idle = drive(&ctx, &mut state, vec![], 100.0);
        assert_eq!((idle.commit, idle.cancel_restore), (None, None));
    }

    #[test]
    fn widget_drag_previews_then_commits_once() {
        let ctx = egui::Context::default();
        let mut state = SeekBarState::default();
        let at = |x: f32| Pos2::new(x, 13.0);
        drive(&ctx, &mut state, vec![], 100.0);
        drive(&ctx, &mut state, vec![egui::Event::PointerMoved(at(300.0)), button(at(300.0), true)], 100.0);
        let output = drive(&ctx, &mut state, vec![egui::Event::PointerMoved(at(500.0))], 100.0);
        assert!(state.is_dragging(), "moving with the button down drags");
        assert!(output.drag_started, "the drag start is reported so the app can pause");
        assert!(output.preview.is_some(), "dragging previews a keyframe seek");
        // Contract: while dragging the tooltip and the overlay show the same
        // time (hence the same thumbnail).
        assert_eq!(
            output.preview.map(|preview| preview.time),
            output.cursor_time
        );
        let output = drive(&ctx, &mut state, vec![button(at(500.0), false)], 100.0);
        assert!(output.commit.is_some(), "release commits the exact seek");
        assert!(output.drag_released, "the release is reported so playback can resume");
        assert!(!state.is_dragging());
        let idle = drive(&ctx, &mut state, vec![], 100.0);
        assert_eq!((idle.commit, idle.cancel_restore), (None, None));
    }

    fn test_texture(ctx: &egui::Context) -> egui::TextureHandle {
        ctx.load_texture(
            "seek-tooltip-test",
            egui::ColorImage::from_rgba_unmultiplied([1, 1], &[255, 255, 255, 255]),
            egui::TextureOptions::NEAREST,
        )
    }

    #[test]
    fn widget_click_commits_to_the_shown_image_time() {
        let ctx = egui::Context::default();
        let texture = test_texture(&ctx);
        let mut state = SeekBarState::default();
        let at = |x: f32| Pos2::new(x, 13.0);
        drive(&ctx, &mut state, vec![], 100.0);
        drive(
            &ctx,
            &mut state,
            vec![egui::Event::PointerMoved(at(600.0)), button(at(600.0), true)],
            100.0,
        );
        // The exact tooltip image is at 76.5 s: the click goes there, not to
        // the cursor's ~76.9 s.
        let output = drive_with(
            &ctx,
            &mut state,
            vec![button(at(600.0), false)],
            100.0,
            Some(TooltipImage {
                time: 76.5,
                current: true,
                texture: &texture,
            }),
        );
        assert_eq!(output.commit, Some(76.5));
        // Regression: cursor_time must stay the REAL pointer time, not the
        // image time, or the app would keep requesting the same image forever.
        let cursor = output.cursor_time.unwrap();
        assert!((cursor - 76.5).abs() > 0.1, "cursor_time = {cursor}");
    }

    #[test]
    fn widget_click_ignores_a_stale_image_time() {
        let ctx = egui::Context::default();
        let texture = test_texture(&ctx);
        let mut state = SeekBarState::default();
        let at = |x: f32| Pos2::new(x, 13.0);
        drive(&ctx, &mut state, vec![], 100.0);
        drive(
            &ctx,
            &mut state,
            vec![egui::Event::PointerMoved(at(600.0)), button(at(600.0), true)],
            100.0,
        );
        // A stale image is still drawn (no blinking) but cannot decide the
        // click: the cursor wins.
        let output = drive_with(
            &ctx,
            &mut state,
            vec![button(at(600.0), false)],
            100.0,
            Some(TooltipImage {
                time: 5.0,
                current: false,
                texture: &texture,
            }),
        );
        let target = output.commit.unwrap();
        assert!(target > 50.0, "target = {target}");
    }


    #[test]
    fn widget_wheel_moves_the_overlay_away_from_the_tooltip() {
        let ctx = egui::Context::default();
        let mut state = SeekBarState::default();
        let at = |x: f32| Pos2::new(x, 13.0);
        drive(&ctx, &mut state, vec![], 100.0);
        drive(&ctx, &mut state, vec![egui::Event::PointerMoved(at(600.0))], 100.0);
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::Vec2::new(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        };
        let output = drive(&ctx, &mut state, vec![wheel], 100.0);
        assert!(output.wheel_started, "the first notch starts a scrub");
        let preview = output.preview.expect("the overlay gets a preview").time;
        let cursor = output.cursor_time.expect("the tooltip follows the cursor");
        // Contract: wheeling keeps the tooltip on the pointer while the
        // overlay follows the wheel target (~76 s pointer vs 0-5 s target).
        assert!(
            (preview - cursor).abs() > 1.0,
            "preview {preview} vs cursor {cursor}"
        );
    }


    #[test]
    fn widget_wheel_release_commits_the_wheel_target_not_the_cursor() {
        let ctx = egui::Context::default();
        let mut state = SeekBarState::default();
        let at = |x: f32| Pos2::new(x, 13.0);
        let start = Instant::now();
        drive_at(&ctx, &mut state, vec![], 100.0, None, start);
        drive_at(
            &ctx,
            &mut state,
            vec![egui::Event::PointerMoved(at(600.0))],
            100.0,
            None,
            start,
        );
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::Vec2::new(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        };
        let output = drive_at(
            &ctx,
            &mut state,
            vec![wheel],
            100.0,
            None,
            start + Duration::from_millis(10),
        );
        let cursor = output.cursor_time.expect("tooltip follows the cursor");
        let preview = output.preview.expect("overlay follows the wheel").time;
        assert!((preview - cursor).abs() > 1.0, "wheel moved away from the cursor");
        // Stop wheeling: the session settles and commits.
        let release = drive_at(
            &ctx,
            &mut state,
            vec![],
            100.0,
            None,
            start + Duration::from_millis(10) + WHEEL_SETTLE + Duration::from_millis(1),
        );
        assert!(release.wheel_released);
        // Regression: on the release frame the app turns the preview into the
        // WYSIWYG commit target (via the overlay image), so it must still be
        // the wheel position, never the cursor.
        let release_preview = release.preview.expect("preview on release").time;
        assert!(
            (release_preview - cursor).abs() > 1.0,
            "release preview {release_preview} jumped to the cursor {cursor}"
        );
        let committed = release.commit.expect("the wheel session commits");
        assert!(committed < 10.0, "committed {committed}");
    }

    #[test]
    fn widget_escape_cancels_a_drag() {
        let ctx = egui::Context::default();
        let mut state = SeekBarState::default();
        let at = |x: f32| Pos2::new(x, 13.0);
        drive(&ctx, &mut state, vec![], 100.0);
        drive(&ctx, &mut state, vec![egui::Event::PointerMoved(at(300.0)), button(at(300.0), true)], 100.0);
        drive(&ctx, &mut state, vec![egui::Event::PointerMoved(at(500.0))], 100.0);
        let output = drive(
            &ctx,
            &mut state,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            100.0,
        );
        assert_eq!(output.cancel_restore, Some(0.0));
        assert_eq!(output.commit, None);
        assert!(!state.is_dragging());
    }

    #[test]
    fn widget_with_unknown_duration_emits_nothing() {
        let ctx = egui::Context::default();
        let mut state = SeekBarState::default();
        let at = |x: f32| Pos2::new(x, 13.0);
        drive(&ctx, &mut state, vec![], 0.0);
        drive(&ctx, &mut state, vec![egui::Event::PointerMoved(at(600.0)), button(at(600.0), true)], 0.0);
        let output = drive(&ctx, &mut state, vec![button(at(600.0), false)], 0.0);
        assert_eq!(
            (output.preview, output.commit, output.cancel_restore),
            (None, None, None)
        );
        assert!(!state.is_dragging());
    }

    #[test]
    fn ab_region_needs_both_valid_marks() {
        assert_eq!(ab_region(AbLoop { a: 2.0, b: None }, 10.0), None);
        assert_eq!(ab_region(AbLoop { a: 2.0, b: Some(8.0) }, 10.0), Some((0.2, 0.8)));
        // B before A is not a region.
        assert_eq!(ab_region(AbLoop { a: 8.0, b: Some(2.0) }, 10.0), None);
        assert_eq!(ab_region(AbLoop { a: 2.0, b: Some(8.0) }, 0.0), None);
    }

    #[test]
    fn ab_key_cycles_a_then_b_then_clear() {
        assert_eq!(ab_cycle_step(None), AbCycleStep::SetA);
        assert_eq!(ab_cycle_step(Some(AbLoop { a: 2.0, b: None })), AbCycleStep::SetB);
        assert_eq!(ab_cycle_step(Some(AbLoop { a: 2.0, b: Some(8.0) })), AbCycleStep::Clear);
    }

    #[test]
    fn tooltip_is_a_fifth_of_the_video_surface_above_the_panel() {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));
        let video = Rect::from_min_size(Pos2::new(0.0, 40.0), Vec2::new(1000.0, 500.0));
        let bottom = 700.0;
        let rect = tooltip_rect(video, 500.0, bottom, screen);
        assert_eq!(rect.size(), video.size() / 5.0);
        assert_eq!(rect.bottom(), bottom);
        assert_eq!(rect.center().x, 500.0);
        // Near the right edge it stays inside the screen.
        let rect = tooltip_rect(video, 1199.0, bottom, screen);
        assert!(screen.contains_rect(rect));
        // Portrait surface: the size budget still follows the surface; the
        // painted frame hugs the image inside it (tooltip_image_rect).
        let portrait = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 800.0));
        let rect = tooltip_rect(portrait, 300.0, bottom, screen);
        assert_eq!(rect.size(), portrait.size() / 5.0);
    }

    #[test]
    fn tooltip_image_frame_hugs_the_image_and_scales_with_the_surface() {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));
        let video = Rect::from_min_size(Pos2::new(0.0, 40.0), Vec2::new(1000.0, 500.0));
        let image = Vec2::new(1920.0, 1080.0); // the video's own aspect
        let rect = tooltip_image_rect(video, 500.0, 700.0, screen, image);
        assert_eq!(rect.bottom(), 700.0);
        assert_eq!(rect.center().x, 500.0);
        // No black bars: the frame has the image aspect.
        assert!((rect.width() / rect.height() - image.x / image.y).abs() < 1e-4);
        // It never exceeds the 1:5 surface budget.
        assert!(rect.width() <= video.width() / 5.0 + 0.01);
        assert!(rect.height() <= video.height() / 5.0 + 0.01);
        // Proportional to the video surface: doubling it doubles the frame.
        let big_video = Rect::from_min_size(video.min, video.size() * 2.0);
        let big = tooltip_image_rect(big_video, 500.0, 700.0, screen, image);
        assert!((big.width() - 2.0 * rect.width()).abs() < 0.5);
        assert!((big.height() - 2.0 * rect.height()).abs() < 0.5);
        // Near the right edge it stays inside the screen.
        let edge = tooltip_image_rect(video, 1199.0, 700.0, screen, image);
        assert!(screen.contains_rect(edge));
    }

    #[test]
    fn tooltip_shadow_matches_muffin_and_border_is_one_pixel() {
        let ctx = egui::Context::default();
        let texture = ctx.load_texture(
            "thumb",
            egui::ColorImage::filled([16, 9], Color32::RED),
            egui::TextureOptions::LINEAR,
        );
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                ..Default::default()
            },
            |_ui| {
                show_seek_tooltip(
                    &ctx,
                    SeekTooltip {
                        anchor: Pos2::new(400.0, 100.0),
                        time: 5.0,
                        chapters: &[],
                        thumbnail: Some(&texture),
                        video_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            Vec2::new(800.0, 450.0),
                        )),
                        bottom: 200.0,
                        accent: Color32::WHITE,
                    },
                );
            },
        );
        let rects: Vec<egui::epaint::RectShape> = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(rect) => Some(rect.clone()),
                _ => None,
            })
            .collect();
        output.drop_without_applying_deltas();
        // Muffin focused window shadow: 10 px blur, 3 px down, half opacity.
        let shadow_index = rects
            .iter()
            .position(|rect| rect.blur_width > 0.0)
            .expect("shadow");
        let shadow = &rects[shadow_index];
        assert_eq!(shadow.blur_width, 10.0);
        assert_eq!(shadow.fill.a(), 128);
        assert!(shadow.brush.is_none());
        // The opaque image is painted after the shadow, hugging it.
        let image_index = rects
            .iter()
            .position(|rect| rect.brush.is_some())
            .expect("image");
        assert!(shadow_index < image_index);
        // The border around the image is 1 px.
        let border = rects
            .iter()
            .find(|rect| rect.stroke.width > 0.0)
            .expect("border");
        assert_eq!(border.stroke.width, 1.0);
    }

    #[test]
    fn golden_radius_is_a_small_scaled_fraction() {
        // Proportional to the size...
        let small = golden_radius(Vec2::new(200.0, 100.0));
        let large = golden_radius(Vec2::new(400.0, 200.0));
        assert!((large - 2.0 * small).abs() < 1e-3);
        // ...based on the short side...
        assert_eq!(
            golden_radius(Vec2::new(300.0, 100.0)),
            golden_radius(Vec2::new(100.0, 300.0))
        );
        // ...subtle (a few percent, not a pill)...
        assert!(small > 100.0 * 0.03 && small < 100.0 * 0.1, "radius = {small}");
        // ...and exactly the golden fraction.
        let expected = 216.0 * std::f32::consts::GOLDEN_RATIO.powi(-6);
        assert!((golden_radius(Vec2::new(216.0, 216.0)) - expected).abs() < 1e-2);
        assert_eq!(golden_radius(Vec2::ZERO), 0.0);
    }
}
