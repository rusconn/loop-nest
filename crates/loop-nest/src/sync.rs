//! Keeping the window in step with the controller: the
//! transport display, the track list model, and the periodic
//! tick that drives both.

use std::{
    borrow::Cow,
    cell::RefCell,
    io::{self, Write as _},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use slint::{Model, SharedString, Timer, TimerMode, VecModel, Weak};

use loop_nest_app::Controller;
use loop_nest_core::Track;

use crate::{
    AppWindow, TrackRow, media,
    notifier::{Notifier, show_skipped},
};

// narrowing casts here lose nothing that matters.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn fmt_time(seconds: f64) -> SharedString {
    let total = seconds.max(0.0).round() as u64;
    // Formatted on the stack so the row's string is the only
    // allocation; 24 bytes holds any u64 minute count.
    let mut buf = [0u8; 24];
    let mut cursor = io::Cursor::new(&mut buf[..]);
    let _ = write!(cursor, "{}:{:02}", total / 60, total % 60);
    let len = usize::try_from(cursor.position()).unwrap_or(0);
    std::str::from_utf8(&buf[..len]).unwrap_or_default().into()
}

#[allow(clippy::cast_possible_truncation)]
pub(crate) fn to_f32(seconds: f64) -> f32 {
    seconds as f32
}

/// The current track's loop region in seconds, for the seek
/// bar's colored section; (-1, -1) when there is none.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn loop_range(controller: &Controller) -> (f32, f32) {
    let Some(track) = controller.current() else {
        return (-1.0, -1.0);
    };
    let Some(region) = track.loop_region else {
        return (-1.0, -1.0);
    };
    let rate = f64::from(track.sample_rate);
    (
        to_f32(region.start as f64 / rate),
        to_f32(region.end as f64 / rate),
    )
}

pub(crate) fn display_title(track: &Track) -> Cow<'_, str> {
    if let Some(title) = &track.metadata.title {
        return Cow::Borrowed(title);
    }
    track.path.file_stem().map_or_else(
        || Cow::Owned(track.path.display().to_string()),
        |s| s.to_string_lossy(),
    )
}

fn track_row(controller: &Controller, index: usize) -> TrackRow {
    let track = &controller.tracks()[index];
    TrackRow {
        title: SharedString::from(&*display_title(track)),
        duration: fmt_time(track.duration_secs()),
        index: i32::try_from(index).unwrap_or(i32::MAX),
    }
}

pub(crate) fn track_rows(controller: &Controller) -> Vec<TrackRow> {
    controller
        .visible()
        .iter()
        .map(|&index| track_row(controller, index))
        .collect()
}

/// Bring the list model in line with the controller without
/// throwing the scroll position back to the top: registration
/// only appends (and the filter is monotone), so new rows go
/// on the tail and an unchanged row count means nothing to do.
/// Only a shrinking list (a replacement clearing it, a query
/// change) replaces the model wholesale.
pub(crate) fn sync_model(model: &Rc<VecModel<TrackRow>>, controller: &Controller) {
    let shown = model.row_count();
    let visible = controller.visible();
    if visible.len() > shown {
        // Only the appended tail needs rows built; the rows
        // already shown are unchanged.
        model.extend(
            visible[shown..]
                .iter()
                .map(|&index| track_row(controller, index)),
        );
    } else if visible.len() < shown {
        model.set_vec(track_rows(controller));
    }
}

/// Start a library-changing action, then refresh the track
/// list and resync the transport readouts. Registration
/// itself runs in the background; the sync tick streams the
/// finished tracks in and reports the skipped count when the
/// job completes.
pub(crate) fn apply_open(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    model: &Rc<VecModel<TrackRow>>,
    action: impl FnOnce(&mut Controller),
) {
    action(&mut controller.borrow_mut());
    let controller = controller.borrow();
    sync_model(model, &controller);
    sync_transport(window, &controller);
}

pub(crate) fn sync_transport(window: &AppWindow, controller: &Controller) {
    // While seeking, the seek bar owns the position (and the time
    // readout follows it in the UI); otherwise it tracks playback.
    // The position is pushed at most once a second of playback,
    // and only when the knob's pixel actually moves: every push
    // repaints the window in the software renderer, which cost
    // about 3.5% CPU at three pushes a second while playing
    // (measured 2026-12-23). On long tracks most seconds move
    // the knob less than a pixel, so those pushes — and their
    // repaints — are skipped; the average advance rate stays
    // consistent per track even though individual gaps vary
    // (two seconds, two seconds, one second). While paused the
    // shown position stays where it was, so pausing does not
    // make the bar jump forward to catch up; only a seek or a
    // track change moves it.
    if !window.get_seeking() {
        let position = controller.position();
        let duration = controller.duration();
        let shown = f64::from(window.get_position());
        let bar_width = f64::from(window.get_seek_track_width());
        let pixel_of = |pos: f64| {
            if duration > 0.0 && bar_width > 0.0 {
                (pos / duration * bar_width).floor()
            } else {
                0.0
            }
        };
        let moved = (position - shown).abs();
        // While the time bubble is up its second must keep
        // flipping even when the knob does not move.
        let visible = window.get_seek_hovered()
            || pixel_of(position.round()).to_bits() != pixel_of(shown).to_bits();
        if moved > 1.0 || to_f32(duration).to_bits() != window.get_duration().to_bits() {
            window.set_position(to_f32(position));
        } else if controller.is_playing() && visible {
            // Push the grid value, not the sampled position, so
            // each step is the same size; timer and callback
            // jitter would otherwise vary it. Rounded, not
            // floored, to match the time bubble's readout: a
            // seek landing past a half second would otherwise
            // step the display back a second on release.
            window.set_position(to_f32(position.round()));
        }
    }
    window.set_duration(to_f32(controller.duration()));
    window.set_playing(controller.is_playing());
    window.set_has_track(controller.current().is_some());
    window.set_muted(controller.muted());
    window.set_current_index(
        controller
            .current_index()
            .map_or(-1, |index| i32::try_from(index).unwrap_or(i32::MAX)),
    );
    if !window.get_adjusting() {
        let settings = controller.current_settings();
        window.set_volume(f32::from(settings.volume.get()));
        window.set_pitch(f32::from(settings.pitch.get()));
    }
    let (loop_start, loop_end) = loop_range(controller);
    window.set_loop_start(loop_start);
    window.set_loop_end(loop_end);
}

/// The periodic sync: transport display and media controls.
/// While playing, each tick schedules the next for the moment
/// the position crosses its next second, so the seek bar
/// steps and the seconds readout flips on a regular grid at
/// any pitch instead of stretching and shrinking with a fixed
/// poll interval. While paused nothing is scheduled: actions
/// and background wakes run the tick directly.
pub(crate) struct SyncTick {
    pub(crate) timer: Timer,
    pub(crate) window: Weak<AppWindow>,
    pub(crate) controller: Rc<RefCell<Controller>>,
    pub(crate) model: Rc<VecModel<TrackRow>>,
    pub(crate) media: Rc<media::Media>,
    pub(crate) notifier: Rc<Notifier>,
    /// Set when a background wake has queued a run; cleared
    /// when the run starts, so a burst of finished pieces
    /// coalesces into one sync.
    pub(crate) wake_pending: Arc<AtomicBool>,
}

impl SyncTick {
    pub(crate) fn run(self: &Rc<Self>) {
        self.wake_pending.store(false, Ordering::SeqCst);
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let delay = {
            let mut controller = self.controller.borrow_mut();
            if let Some(error) = controller.poll_pending_measurements() {
                self.notifier.show(&window, &error.to_string());
            }
            let (changed, skipped) = controller.poll_scan();
            if changed {
                sync_model(&self.model, &controller);
            }
            if let Some(skipped) = skipped {
                show_skipped(&window, &self.notifier, skipped);
            }
            sync_transport(&window, &controller);
            for notice in controller.take_notices() {
                self.notifier.show(&window, &notice.to_string());
            }
            self.media.ensure_controls(&window);
            self.media.sync(&controller);
            next_sync_delay(&controller, self.media.needs_retry())
        };
        match delay {
            Some(delay) => {
                let tick = self.clone();
                self.timer
                    .start(TimerMode::SingleShot, delay, move || tick.run());
            }
            None => self.timer.stop(),
        }
    }
}

thread_local! {
    /// The tick background wakes run, registered by `main`. It
    /// lives in a thread local because the tick holds the UI
    /// thread's `Rc`s, which a background thread cannot hold;
    /// the wake itself only posts to the event loop.
    static TICK: RefCell<Option<Rc<SyncTick>>> = const { RefCell::new(None) };
}

/// Register the tick that background wakes (see
/// `loop_nest_app::Wake`) run.
pub(crate) fn register_tick(tick: Rc<SyncTick>) {
    TICK.with_borrow_mut(|slot| *slot = Some(tick));
}

fn run_registered_tick() {
    let tick = TICK.with_borrow(Clone::clone);
    if let Some(tick) = tick {
        tick.run();
    }
}

/// The wake handed to the controller: posts one tick run to
/// the event loop, coalescing a burst of finished pieces
/// into a single sync.
pub(crate) fn wake_fn(pending: Arc<AtomicBool>) -> loop_nest_app::Wake {
    Arc::new(move || {
        if pending.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = slint::invoke_from_event_loop(run_registered_tick);
    })
}

/// How long until the next sync tick, if one is needed.
/// While playing the tick lands just past the position's next
/// second boundary, where the seek bar's one-second grid (see
/// `sync_transport`) steps. The margin covers the position
/// advancing in audio-callback steps, so waking just past the
/// boundary usually reads a position already across it. The
/// wait is always recomputed from the current position, so a
/// pitch change cannot leave the tick spinning on a boundary
/// that moved away. While paused, finished background work
/// wakes the tick itself (see Wake), so the only scheduled
/// retry left is media-control creation waiting for the
/// native window.
pub(crate) fn next_sync_delay(controller: &Controller, media_retry: bool) -> Option<Duration> {
    if !controller.is_playing() {
        return media_retry.then(|| Duration::from_secs(1));
    }
    let rate = f64::from(controller.current_settings().pitch.get()) / 100.0;
    let position = controller.position();
    let boundary = position.floor() + 1.0;
    let boundary_wait =
        Duration::from_secs_f64((boundary - position) / rate) + Duration::from_millis(12);
    Some(boundary_wait.max(Duration::from_millis(5)))
}

// The list's scrollbar fades out shortly after scrolling stops.
