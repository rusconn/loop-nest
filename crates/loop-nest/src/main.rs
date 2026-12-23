// A GUI app: no console window behind it on Windows.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use slint::{Model, ModelRc, Timer, TimerMode, VecModel, Weak};

use loop_nest_app::{Controller, cocoa_key_edit};
use loop_nest_core::{Pitch, Track, Volume};

mod geometry;
mod media;
mod platform;

slint::include_modules!();

// Durations are human-scale and non-negative once clamped, so the
// narrowing casts here lose nothing that matters.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn fmt_time(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

#[allow(clippy::cast_possible_truncation)]
fn to_f32(seconds: f64) -> f32 {
    seconds as f32
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn to_percent(value: f32) -> u64 {
    value.round().max(0.0) as u64
}

fn snap_volume(value: f32) -> f32 {
    (value / 5.0).round() * 5.0
}

/// The current track's loop region in seconds, for the seek
/// bar's colored section; (-1, -1) when there is none.
#[allow(clippy::cast_precision_loss)]
fn loop_range(controller: &Controller) -> (f32, f32) {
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

fn display_title(track: &Track) -> String {
    track.metadata.title.clone().unwrap_or_else(|| {
        track.path.file_stem().map_or_else(
            || track.path.display().to_string(),
            |s| s.to_string_lossy().into_owned(),
        )
    })
}

fn track_rows(controller: &Controller) -> Vec<TrackRow> {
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
fn sync_model(model: &Rc<VecModel<TrackRow>>, controller: &Controller) {
    let rows = track_rows(controller);
    let shown = model.row_count();
    if rows.len() > shown {
        model.extend(rows.into_iter().skip(shown));
    } else if rows.len() < shown {
        model.set_vec(rows);
    }
}

/// Transient notices (the snackbar above the player): a new
/// message replaces the visible one and restarts its timer.
/// While the pointer hovers over the notice the timer pauses,
/// so the text can be read at leisure; leaving restarts the
/// full interval.
struct Notifier {
    timer: Timer,
    hovered: Cell<bool>,
}

impl Notifier {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            timer: Timer::default(),
            hovered: Cell::new(false),
        })
    }

    fn show(&self, window: &AppWindow, text: &str) {
        window.set_notice(text.into());
        window.set_notice_visible(true);
        if self.hovered.get() {
            self.timer.stop();
        } else {
            self.arm(window);
        }
    }

    fn set_hovered(&self, window: &AppWindow, hovered: bool) {
        self.hovered.set(hovered);
        if hovered {
            self.timer.stop();
        } else if window.get_notice_visible() {
            self.arm(window);
        }
    }

    fn arm(&self, window: &AppWindow) {
        let weak = window.as_weak();
        self.timer
            .start(TimerMode::SingleShot, Duration::from_secs(5), move || {
                if let Some(window) = weak.upgrade() {
                    window.set_notice_visible(false);
                }
            });
    }

    fn dismiss(&self, window: &AppWindow) {
        self.timer.stop();
        window.set_notice_visible(false);
    }
}

/// Reports the files a finished registration could not load,
/// if any. Added-track counts are not reported: the list
/// itself shows them. (File names and reasons are future
/// work.)
fn show_skipped(window: &AppWindow, notifier: &Rc<Notifier>, count: usize) {
    if count > 0 {
        let noun = if count == 1 { "file" } else { "files" };
        notifier.show(window, &format!("{count} {noun} could not be loaded"));
    }
}

/// Start a library-changing action, then refresh the track
/// list and resync the transport readouts. Registration
/// itself runs in the background; the sync tick streams the
/// finished tracks in and reports the skipped count when the
/// job completes.
fn apply_open(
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

fn sync_transport(window: &AppWindow, controller: &Controller) {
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
struct SyncTick {
    timer: Timer,
    window: Weak<AppWindow>,
    controller: Rc<RefCell<Controller>>,
    model: Rc<VecModel<TrackRow>>,
    media: Rc<media::Media>,
    notifier: Rc<Notifier>,
}

impl SyncTick {
    fn run(self: &Rc<Self>) {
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
fn next_sync_delay(controller: &Controller) -> Duration {
    const IDLE_CADENCE: Duration = Duration::from_secs(1);
    if controller.is_scanning() {
        // Finished tracks join the list in batches; 50ms keeps
        // the growth smooth without redrawing per track.
        return Duration::from_millis(50);
    }
    if controller.has_pending_measurement() {
        // A selected track starts as soon as its loudness
        // measurement lands; poll closely until then.
        return Duration::from_millis(10);
    }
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
fn wire_scroll_hide(window: &AppWindow) {
    let scroll_timer = Timer::default();
    window.on_scrolled({
        let weak = window.as_weak();
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let weak = window.as_weak();
            scroll_timer.start(
                TimerMode::SingleShot,
                Duration::from_millis(800),
                move || {
                    if let Some(window) = weak.upgrade() {
                        window.set_scroll_active(false);
                    }
                },
            );
        }
    });
}

fn wire_transport(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    notifier: &Rc<Notifier>,
    tick: &Rc<SyncTick>,
) {
    // Each action runs the sync tick at once instead of
    // waiting for the periodic one: the display follows
    // immediately, and the tick's schedule re-aligns to the
    // new position, pitch, and playing state.
    window.on_select_track({
        let controller = controller.clone();
        let notifier = notifier.clone();
        let tick = tick.clone();
        let weak = window.as_weak();
        move |index| {
            let Ok(index) = usize::try_from(index) else {
                return;
            };
            let Some(window) = weak.upgrade() else {
                return;
            };
            if let Err(error) = controller.borrow_mut().select(index) {
                notifier.show(&window, &error.to_string());
            }
            tick.run();
        }
    });

    window.on_toggle_playback({
        let controller = controller.clone();
        let notifier = notifier.clone();
        let tick = tick.clone();
        let weak = window.as_weak();
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if let Err(error) = controller.borrow_mut().toggle() {
                notifier.show(&window, &error.to_string());
            }
            tick.run();
        }
    });

    window.on_seek({
        let controller = controller.clone();
        let tick = tick.clone();
        move |seconds| {
            controller.borrow().seek_to(f64::from(seconds));
            // The player already reports the seek target as its
            // position, so the display can follow at once instead
            // of waiting for the next periodic sync.
            tick.run();
        }
    });

    window.on_seek_relative({
        let controller = controller.clone();
        let tick = tick.clone();
        move |delta| {
            controller.borrow().seek_by(f64::from(delta));
            tick.run();
        }
    });
}

fn wire_settings(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    notifier: &Rc<Notifier>,
) {
    let volume_timer = Rc::new(Timer::default());
    let pitch_timer = Rc::new(Timer::default());

    window.on_volume_changed({
        let controller = controller.clone();
        let weak = window.as_weak();
        move |value| {
            // The volume moves in steps of 5, as in the Web version:
            // snap the slider itself so the drag lands on a step.
            let value = snap_volume(value);
            if let Some(window) = weak.upgrade() {
                window.set_volume(value);
            }
            // Dragging the volume out of a mute unmutes: the
            // slider's value is what should be heard.
            let mut controller = controller.borrow_mut();
            if controller.muted() {
                controller.set_muted(false);
            }
            controller.apply_volume(Volume::new(to_percent(value)));
        }
    });

    window.on_volume_released({
        let controller = controller.clone();
        let notifier = notifier.clone();
        let volume_timer = volume_timer.clone();
        let weak = window.as_weak();
        move |value| {
            // The immediate save in the controller supersedes a
            // deferred stepped one; its timer has nothing to do.
            volume_timer.stop();
            let Some(window) = weak.upgrade() else {
                return;
            };
            let value = snap_volume(value);
            if let Some(notice) = controller
                .borrow_mut()
                .set_volume(Volume::new(to_percent(value)))
            {
                notifier.show(&window, &notice.to_string());
            }
        }
    });

    wire_volume_stepped(window, controller, notifier, &volume_timer);

    window.on_pitch_changed({
        let controller = controller.clone();
        let weak = window.as_weak();
        move |value| {
            // The pitch moves in steps of 1 percent: snap the
            // slider itself so the drag lands on a step. The new
            // rate applies live at the player's output.
            let value = value.round();
            if let Some(window) = weak.upgrade() {
                window.set_pitch(value);
            }
            controller
                .borrow()
                .apply_pitch(Pitch::new(to_percent(value)));
        }
    });

    window.on_pitch_released({
        let controller = controller.clone();
        let notifier = notifier.clone();
        let pitch_timer = pitch_timer.clone();
        let weak = window.as_weak();
        move |value| {
            // The immediate save supersedes a deferred stepped
            // one, as in on_volume_released.
            pitch_timer.stop();
            let Some(window) = weak.upgrade() else {
                return;
            };
            if let Some(notice) = controller
                .borrow_mut()
                .set_pitch(Pitch::new(to_percent(value)))
            {
                notifier.show(&window, &notice.to_string());
            }
        }
    });

    wire_pitch_stepped(window, controller, notifier, &pitch_timer);

    window.on_toggle_mute({
        let controller = controller.clone();
        let weak = window.as_weak();
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let muted = !controller.borrow().muted();
            controller.borrow_mut().set_muted(muted);
            sync_transport(&window, &controller.borrow());
        }
    });

    window.on_reset_pitch({
        let controller = controller.clone();
        let notifier = notifier.clone();
        let weak = window.as_weak();
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if let Some(notice) = controller.borrow_mut().set_pitch(Pitch::new(100)) {
                notifier.show(&window, &notice.to_string());
            }
            sync_transport(&window, &controller.borrow());
        }
    });
}

/// Keyboard steps defer their save in the controller; this
/// restarts the settle timer that commits it, so a repeat
/// burst lands as one save of the final value.
fn wire_volume_stepped(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    notifier: &Rc<Notifier>,
    timer: &Rc<Timer>,
) {
    window.on_volume_stepped({
        let controller = controller.clone();
        let notifier = notifier.clone();
        let timer = timer.clone();
        let weak = window.as_weak();
        move |value| {
            let Some(target) = controller.borrow().save_target() else {
                return;
            };
            let volume = Volume::new(to_percent(snap_volume(value)));
            let notice = controller.borrow_mut().defer_volume(target, volume);
            if let Some(notice) = notice
                && let Some(window) = weak.upgrade()
            {
                notifier.show(&window, &notice.to_string());
            }
            let controller = controller.clone();
            let notifier = notifier.clone();
            let weak = weak.clone();
            timer.start(
                TimerMode::SingleShot,
                Duration::from_millis(300),
                move || {
                    let notice = controller.borrow_mut().commit_volume();
                    if let Some(notice) = notice
                        && let Some(window) = weak.upgrade()
                    {
                        notifier.show(&window, &notice.to_string());
                    }
                },
            );
        }
    });
}

fn wire_pitch_stepped(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    notifier: &Rc<Notifier>,
    timer: &Rc<Timer>,
) {
    window.on_pitch_stepped({
        let controller = controller.clone();
        let notifier = notifier.clone();
        let timer = timer.clone();
        let weak = window.as_weak();
        move |value| {
            let Some(target) = controller.borrow().save_target() else {
                return;
            };
            let pitch = Pitch::new(to_percent(value.round()));
            let notice = controller.borrow_mut().defer_pitch(target, pitch);
            if let Some(notice) = notice
                && let Some(window) = weak.upgrade()
            {
                notifier.show(&window, &notice.to_string());
            }
            let controller = controller.clone();
            let notifier = notifier.clone();
            let weak = weak.clone();
            timer.start(
                TimerMode::SingleShot,
                Duration::from_millis(300),
                move || {
                    let notice = controller.borrow_mut().commit_pitch();
                    if let Some(notice) = notice
                        && let Some(window) = weak.upgrade()
                    {
                        notifier.show(&window, &notice.to_string());
                    }
                },
            );
        }
    });
}

/// Re-apply a query: filter the library and refresh the list
/// and the search button's lit state.
fn apply_query(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    model: &Rc<VecModel<TrackRow>>,
    query: &str,
) {
    let mut controller = controller.borrow_mut();
    controller.set_query(query);
    model.set_vec(track_rows(&controller));
    window.set_search_active(controller.is_filtering());
}

fn wire_search(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    model: &Rc<VecModel<TrackRow>>,
    notifier: &Rc<Notifier>,
    tick: &Rc<SyncTick>,
) {
    window.on_search_edited({
        let controller = controller.clone();
        let model = model.clone();
        let weak = window.as_weak();
        move |text| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            apply_query(&window, &controller, &model, text.as_str());
        }
    });

    // The search field's Cocoa key bindings: the edit is
    // computed here, then written back (the text through the
    // bound property, the selection through the UI function),
    // because a programmatic text change raises no `edited`.
    window.on_search_edit_key({
        let controller = controller.clone();
        let model = model.clone();
        let weak = window.as_weak();
        let kill: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
        move |key, shift, anchor, cursor| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let text = window.get_search_query().to_string();
            let anchor = usize::try_from(anchor).unwrap_or(0);
            let cursor = usize::try_from(cursor).unwrap_or(0);
            let Some(edit) = cocoa_key_edit(
                &text,
                anchor,
                cursor,
                key.as_str(),
                shift,
                &mut kill.borrow_mut(),
            ) else {
                return;
            };
            if let Some(new_text) = &edit.text {
                window.set_search_query(new_text.as_str().into());
                apply_query(&window, &controller, &model, new_text);
            }
            let anchor = i32::try_from(edit.anchor).unwrap_or(i32::MAX);
            let cursor = i32::try_from(edit.cursor).unwrap_or(i32::MAX);
            window.set_search_selection_anchor(anchor);
            window.set_search_selection_cursor(cursor);
            window.set_search_selection_request(window.get_search_selection_request() + 1);
        }
    });

    // Enter in the search field: play the first match (the UI
    // has already closed the field by the time this runs).
    window.on_search_accepted({
        let controller = controller.clone();
        let notifier = notifier.clone();
        let tick = tick.clone();
        let weak = window.as_weak();
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Some(index) = controller.borrow().visible().first().copied() else {
                return;
            };
            if let Err(error) = controller.borrow_mut().select(index) {
                notifier.show(&window, &error.to_string());
            }
            sync_transport(&window, &controller.borrow());
            tick.run();
        }
    });
}

fn wire_openers(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    model: &Rc<VecModel<TrackRow>>,
    notifier: &Rc<Notifier>,
    tick: &Rc<SyncTick>,
) {
    window.on_open_folder({
        let controller = controller.clone();
        let model = model.clone();
        let tick = tick.clone();
        let weak = window.as_weak();
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Some(folders) = rfd::FileDialog::new().pick_folders() else {
                return;
            };
            apply_open(&window, &controller, &model, |controller| {
                controller.open_paths(&folders);
            });
            tick.run();
        }
    });

    window.on_add_files({
        let controller = controller.clone();
        let model = model.clone();
        let tick = tick.clone();
        let weak = window.as_weak();
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Some(files) = rfd::FileDialog::new()
                .add_filter("Audio", &["ogg", "mp3", "wav", "m4a", "flac"])
                .pick_files()
            else {
                return;
            };
            apply_open(&window, &controller, &model, |controller| {
                controller.open_paths(&files);
            });
            tick.run();
        }
    });

    window.on_dismiss_notice({
        let notifier = notifier.clone();
        let weak = window.as_weak();
        move || {
            if let Some(window) = weak.upgrade() {
                notifier.dismiss(&window);
            }
        }
    });

    window.on_notice_hover_changed({
        let notifier = notifier.clone();
        let weak = window.as_weak();
        move |hovered| {
            if let Some(window) = weak.upgrade() {
                notifier.set_hovered(&window, hovered);
            }
        }
    });
}

// External file drops arrive as winit events (HoveredFile /
// DroppedFile, one per file): Slint's DropArea only sees drags
// that start inside the app in this version. The window's one
// winit hook also serves the geometry placement and the search
// field's Ctrl-[ close (see the match below).
fn wire_drop(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    model: &Rc<VecModel<TrackRow>>,
    restorer: &geometry::PositionRestorer,
    tick: &Rc<SyncTick>,
) {
    use slint::winit_030::{
        EventResult, WinitWindowAccessor,
        winit::{
            event::{ElementState, KeyEvent, WindowEvent},
            keyboard::{Key, ModifiersState},
            window::Theme,
        },
    };

    let pending: Rc<RefCell<Vec<PathBuf>>> = Rc::new(RefCell::new(Vec::new()));
    let timer = Rc::new(Timer::default());
    let modifiers = Rc::new(Cell::new(ModifiersState::empty()));
    let themed = Rc::new(Cell::new(false));
    window.window().on_winit_window_event({
        let weak = window.as_weak();
        let pending = pending.clone();
        let timer = timer.clone();
        let modifiers = modifiers.clone();
        let controller = controller.clone();
        let model = model.clone();
        let restorer = restorer.clone();
        let themed = themed.clone();
        let tick = tick.clone();
        move |window, event| {
            // The filter runs before the event is handled (and
            // before the first frame is presented), with the
            // winit window already existing: the restored
            // position's one-shot placement hooks in here for
            // renderers that never call the rendering notifier.
            restorer.place(window);
            // The UI is dark whatever the system theme is, so
            // the title bar is dark too, instead of following
            // the system into a two-tone window.
            if !themed.replace(true) {
                window.with_winit_window(|winit_window| {
                    winit_window.set_theme(Some(Theme::Dark));
                });
                platform::dress_window(window);
            }
            match event {
                WindowEvent::ModifiersChanged(changed) => {
                    modifiers.set(changed.state());
                }
                // Ctrl-[ closes the search field, as Esc does.
                // The focused text field accepts the key before
                // it can bubble to the search row's key scope, so
                // it is intercepted here, below Slint (where the
                // physical Control key also reports as itself,
                // not as Slint's `meta`).
                WindowEvent::KeyboardInput {
                    event:
                        KeyEvent {
                            logical_key: Key::Character(text),
                            state: ElementState::Pressed,
                            ..
                        },
                    ..
                } if text.as_str() == "[" && modifiers.get().control_key() => {
                    if let Some(window) = weak.upgrade()
                        && window.get_search_open()
                    {
                        window.set_search_open(false);
                    }
                }
                WindowEvent::HoveredFile(_) => {
                    if let Some(window) = weak.upgrade() {
                        window.set_drop_hover(true);
                    }
                }
                WindowEvent::HoveredFileCancelled => {
                    if let Some(window) = weak.upgrade() {
                        window.set_drop_hover(false);
                    }
                }
                WindowEvent::DroppedFile(path) => {
                    if let Some(window) = weak.upgrade() {
                        window.set_drop_hover(false);
                    }
                    pending.borrow_mut().push(path.clone());
                    // A multi-file drop arrives as one event per
                    // file; wait a beat and handle the batch once.
                    let pending = pending.clone();
                    let controller = controller.clone();
                    let model = model.clone();
                    let weak = weak.clone();
                    let tick = tick.clone();
                    timer.start(
                        TimerMode::SingleShot,
                        Duration::from_millis(100),
                        move || {
                            let Some(window) = weak.upgrade() else {
                                return;
                            };
                            let paths = std::mem::take(&mut *pending.borrow_mut());
                            if !paths.is_empty() {
                                apply_open(&window, &controller, &model, |controller| {
                                    controller.open_paths(&paths);
                                });
                                tick.run();
                            }
                        },
                    );
                }
                _ => {}
            }
            EventResult::Propagate
        }
    });
}

fn main() -> Result<(), slint::PlatformError> {
    platform::prepare();
    // The software renderer keeps the footprint small (measured
    // well below femtovg at this window size), and the scene is a
    // few hundred pixels of flat UI, so CPU rendering is cheap.
    let _ = slint::BackendSelector::new()
        .backend_name("winit".to_owned())
        .renderer_name("software".to_owned())
        .select();

    let Some(controller) = Controller::start() else {
        eprintln!("loop-nest: could not determine the application directories");
        return Ok(());
    };
    let controller = Rc::new(RefCell::new(controller));
    let window = AppWindow::new()?;
    {
        let controller = controller.borrow();
        let font = controller.font_config();
        window.set_ui_font_family(
            font.family
                .clone()
                .unwrap_or_else(|| platform::UI_FONT_FAMILY.to_owned())
                .into(),
        );
        #[allow(clippy::cast_possible_truncation)]
        window.set_ui_font_size(font.size as f32);
        #[allow(clippy::cast_possible_truncation)]
        window.set_ui_font_weight(font.weight as i32);
    }
    platform::clear_window_icon(&window);

    let restorer = geometry::wire_window_geometry(&window, &controller);

    let model = Rc::new(VecModel::from(track_rows(&controller.borrow())));
    window.set_tracks(ModelRc::from(model.clone()));
    let notifier = Notifier::new();
    wire_scroll_hide(&window);
    {
        let controller = controller.borrow();
        if !controller.notices().is_empty() {
            let text = controller
                .notices()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ");
            notifier.show(&window, &text);
        }
    }
    sync_transport(&window, &controller.borrow());

    let media = media::wire_media(&window, &controller, &notifier);
    let tick = Rc::new(SyncTick {
        timer: Timer::default(),
        window: window.as_weak(),
        controller: controller.clone(),
        model: model.clone(),
        media,
        notifier: notifier.clone(),
    });

    {
        let wake_tick = tick.clone();
        tick.media.set_wake(Rc::new(move || wake_tick.run()));
    }
    wire_transport(&window, &controller, &notifier, &tick);

    wire_settings(&window, &controller, &notifier);

    wire_openers(&window, &controller, &model, &notifier, &tick);

    wire_search(&window, &controller, &model, &notifier, &tick);

    wire_drop(&window, &controller, &model, &restorer, &tick);

    tick.run();

    let result = window.run();
    // Keyboard steps taken just before the quit still land.
    controller.borrow_mut().flush_deferred();
    result
}
