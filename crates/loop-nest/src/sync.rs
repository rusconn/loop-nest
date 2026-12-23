//! Keeping the window in step with the controller: the
//! transport display, the track list model, and the periodic
//! tick that drives both.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use slint::{ComponentHandle, Model, Timer, TimerMode, VecModel, Weak};

use loop_nest_app::Controller;
use loop_nest_core::Track;

use crate::{
    AppWindow, TrackRow, geometry, media,
    notifier::{Notifier, show_skipped},
};

// narrowing casts here lose nothing that matters.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn fmt_time(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    format!("{}:{:02}", total / 60, total % 60)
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

pub(crate) fn display_title(track: &Track) -> String {
    track.metadata.title.clone().unwrap_or_else(|| {
        track.path.file_stem().map_or_else(
            || track.path.display().to_string(),
            |s| s.to_string_lossy().into_owned(),
        )
    })
}

pub(crate) fn track_rows(controller: &Controller) -> Vec<TrackRow> {
    controller
        .visible()
        .iter()
        .map(|&index| {
            let track = &controller.tracks()[index];
            TrackRow {
                title: display_title(track).into(),
                duration: fmt_time(track.duration_secs()).into(),
                index: i32::try_from(index).unwrap_or(i32::MAX),
            }
        })
        .collect()
}

/// Bring the list model in line with the controller without
/// throwing the scroll position back to the top: registration
/// only appends (and the filter is monotone), so new rows go
/// on the tail and an unchanged row count means nothing to do.
/// Only a shrinking list (a replacement clearing it, a query
/// change) replaces the model wholesale.
pub(crate) fn sync_model(model: &Rc<VecModel<TrackRow>>, controller: &Controller) {
    let rows = track_rows(controller);
    let shown = model.row_count();
    if rows.len() > shown {
        model.extend(rows.into_iter().skip(shown));
    } else if rows.len() < shown {
        model.set_vec(rows);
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
    // The position is only pushed when the change is visible —
    // the seek bar moves a pixel, or the readout's second flips —
    // and at most twice a second of playback: every push
    // repaints the window in the software renderer, which cost
    // about 3.5% CPU at three pushes a second while playing
    // (measured 2026-12-23). The half-second grid also keeps
    // the bar's steps regular on short tracks, where a pixel is
    // a fraction of a second. While paused the shown position
    // stays where it was, so pausing does not make the bar jump
    // forward to catch up; only a seek or a track change moves
    // it.
    if !window.get_seeking() {
        let position = controller.position();
        let duration = controller.duration();
        let shown = f64::from(window.get_position());
        // The seek bar's width: the window minus the pill's
        // padding, buttons and readout, roughly.
        let scale = window.window().scale_factor();
        let width = f64::from(window.window().size().to_logical(scale).width);
        let bar_width = (width - 190.0).max(40.0);
        let pixel = if duration > 0.0 {
            duration / bar_width
        } else {
            0.0
        };
        let moved = (position - shown).abs();
        let visible = position.round().to_bits() != shown.round().to_bits()
            || (position * 2.0).floor().to_bits() != (shown * 2.0).floor().to_bits()
                && moved >= pixel;
        if moved > 1.0 || to_f32(duration).to_bits() != window.get_duration().to_bits() {
            window.set_position(to_f32(position));
        } else if controller.is_playing() && visible {
            // Push the grid value, not the sampled position, so
            // each step is the same size; timer and callback
            // jitter would otherwise vary it.
            window.set_position(to_f32((position * 2.0).floor() / 2.0));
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

/// The periodic sync: transport display, window geometry, and
/// media controls. While playing, each tick schedules the next
/// for the moment the position crosses its next half-second,
/// so the seek bar steps and the seconds readout flips on a
/// regular grid at any pitch instead of stretching and
/// shrinking with a fixed poll interval.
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
            controller.set_window_geometry(geometry::current_window_geometry(&window));
            self.media.ensure_controls(&window);
            self.media.sync(&controller);
            next_sync_delay(&controller)
        };
        let tick = self.clone();
        self.timer
            .start(TimerMode::SingleShot, delay, move || tick.run());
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

/// How long until the next sync tick. While playing the tick
/// lands just past the position's next half-second boundary:
/// the readout rounds to the nearest second, so it flips
/// there, and the seek bar's half-second grid (see
/// `sync_transport`) steps there too, keeping both regular.
/// The margin covers the position advancing in audio-callback
/// steps, so waking just past the boundary usually reads a
/// position already across it. The wait is always recomputed
/// from the current position, so a pitch change cannot leave
/// the tick spinning on a boundary that moved away.
pub(crate) fn next_sync_delay(controller: &Controller) -> Duration {
    // Finished background work wakes the tick itself (see
    // Wake), so the idle cadence is only a safety net, plus
    // the geometry save and media-controls retry riding on it.
    const IDLE_CADENCE: Duration = Duration::from_secs(1);
    if !controller.is_playing() {
        return IDLE_CADENCE;
    }
    let rate = f64::from(controller.current_settings().pitch.get()) / 100.0;
    let position = controller.position();
    let boundary = (position * 2.0).floor().mul_add(0.5, 0.5);
    let boundary_wait =
        Duration::from_secs_f64((boundary - position) / rate) + Duration::from_millis(12);
    boundary_wait.max(Duration::from_millis(5))
}

// The list's scrollbar fades out shortly after scrolling stops.
