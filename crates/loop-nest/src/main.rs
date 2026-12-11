// A GUI app: no console window behind it on Windows.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use slint::{ModelRc, Timer, TimerMode, VecModel, Weak};

use loop_nest_app::{Controller, cocoa_key_edit};
use loop_nest_core::{Pitch, Track, Volume};

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)] // objc 0.2 macros test cfg(cargo-clippy)
mod now_playing;

mod geometry;
mod media;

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

/// Transient notices (the snackbar above the player): a new
/// message replaces the visible one and restarts its timer.
struct Notifier {
    timer: Timer,
}

impl Notifier {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            timer: Timer::default(),
        })
    }

    fn show(&self, window: &AppWindow, text: &str) {
        window.set_notice(text.into());
        window.set_notice_visible(true);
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

fn skipped_snapshot(controller: &Controller) -> HashSet<PathBuf> {
    controller.skipped().iter().cloned().collect()
}

/// Reports the files an open action just failed to load, if any.
/// Added-track counts are not reported: the list itself shows
/// them. (File names and reasons are future work.)
fn show_new_skipped(
    window: &AppWindow,
    controller: &Controller,
    notifier: &Rc<Notifier>,
    before: &HashSet<PathBuf>,
) {
    let count = controller
        .skipped()
        .iter()
        .filter(|path| !before.contains(*path))
        .count();
    if count > 0 {
        let noun = if count == 1 { "file" } else { "files" };
        notifier.show(window, &format!("{count} {noun} could not be loaded"));
    }
}

/// Run a library-changing action, then refresh the track list,
/// report any files that failed to load, and resync the
/// transport readouts.
fn apply_open(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    model: &Rc<VecModel<TrackRow>>,
    notifier: &Rc<Notifier>,
    action: impl FnOnce(&mut Controller),
) {
    let before = skipped_snapshot(&controller.borrow());
    action(&mut controller.borrow_mut());
    let controller = controller.borrow();
    model.set_vec(track_rows(&controller));
    show_new_skipped(window, &controller, notifier, &before);
    sync_transport(window, &controller);
}

fn sync_transport(window: &AppWindow, controller: &Controller) {
    // While seeking, the seek bar owns the position (and the time
    // readout follows it in the UI); otherwise it tracks playback.
    if !window.get_seeking() {
        window.set_position(to_f32(controller.position()));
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
/// for whichever comes first, the seek bar's cadence or the
/// moment the displayed second changes, so the seconds
/// readout changes on its boundary at any pitch instead of
/// stretching and shrinking with a fixed poll interval. Every
/// tick updates both the readout and the bar, so a boundary
/// tick also resets the bar's cadence and the two never redraw
/// back to back.
struct SyncTick {
    timer: Timer,
    window: Weak<AppWindow>,
    controller: Rc<RefCell<Controller>>,
    media: Rc<media::Media>,
}

impl SyncTick {
    fn run(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let delay = {
            let mut controller = self.controller.borrow_mut();
            sync_transport(&window, &controller);
            controller.set_window_geometry(geometry::current_window_geometry(&window));
            self.media.sync(&controller);
            next_sync_delay(&controller)
        };
        let tick = self.clone();
        self.timer
            .start(TimerMode::SingleShot, delay, move || tick.run());
    }
}

/// How long until the next sync tick. The readout rounds to
/// the nearest second, so it changes where the position
/// crosses a half-second; the margin covers the position
/// advancing in audio-callback steps, so waking just past the
/// boundary usually reads a position already across it. The
/// wait is always recomputed from the current position, so a
/// pitch change cannot leave the tick spinning on a boundary
/// that moved away.
fn next_sync_delay(controller: &Controller) -> Duration {
    const BAR_CADENCE: Duration = Duration::from_millis(333);
    if !controller.is_playing() {
        return BAR_CADENCE;
    }
    let rate = f64::from(controller.current_settings().pitch.get()) / 100.0;
    let position = controller.position();
    let boundary = (position + 0.5).floor() + 0.5;
    let boundary_wait =
        Duration::from_secs_f64((boundary - position) / rate) + Duration::from_millis(12);
    boundary_wait.min(BAR_CADENCE).max(Duration::from_millis(5))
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
        }
    });
}

fn wire_openers(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    model: &Rc<VecModel<TrackRow>>,
    notifier: &Rc<Notifier>,
) {
    window.on_open_folder({
        let controller = controller.clone();
        let model = model.clone();
        let notifier = notifier.clone();
        let weak = window.as_weak();
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Some(folder) = rfd::FileDialog::new().pick_folder() else {
                return;
            };
            apply_open(&window, &controller, &model, &notifier, |controller| {
                controller.open_folder(&folder);
            });
        }
    });

    window.on_add_files({
        let controller = controller.clone();
        let model = model.clone();
        let notifier = notifier.clone();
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
            apply_open(&window, &controller, &model, &notifier, |controller| {
                controller.open_paths(&files);
            });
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
    notifier: &Rc<Notifier>,
    restorer: &geometry::PositionRestorer,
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
        let notifier = notifier.clone();
        let controller = controller.clone();
        let model = model.clone();
        let restorer = restorer.clone();
        let themed = themed.clone();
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
                #[cfg(target_os = "windows")]
                {
                    set_caption_colors(window);
                    set_window_icons(window);
                }
                #[cfg(target_os = "macos")]
                match_title_bar_to_background(window);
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
                    let notifier = notifier.clone();
                    let weak = weak.clone();
                    timer.start(
                        TimerMode::SingleShot,
                        Duration::from_millis(100),
                        move || {
                            let Some(window) = weak.upgrade() else {
                                return;
                            };
                            let paths = std::mem::take(&mut *pending.borrow_mut());
                            if !paths.is_empty() {
                                apply_open(&window, &controller, &model, &notifier, |controller| {
                                    controller.open_paths(&paths);
                                });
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

/// The platform's system monospace, by family name (see
/// ui-font-family in app-window.slint for why it is chosen
/// here). A missing family falls back to a proportional font,
/// so each name is the one its platform ships by default.
#[cfg(target_os = "macos")]
const UI_FONT_FAMILY: &str = "Menlo";
#[cfg(target_os = "windows")]
const UI_FONT_FAMILY: &str = "Consolas";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const UI_FONT_FAMILY: &str = "DejaVu Sans Mono";

/// The window's HWND, once the native window exists.
#[cfg(target_os = "windows")]
fn hwnd(window: &slint::Window) -> Option<*mut std::ffi::c_void> {
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    window
        .with_winit_window(|winit_window| {
            match winit_window.window_handle().map(|handle| handle.as_raw()) {
                Ok(RawWindowHandle::Win32(handle)) => {
                    Some(handle.hwnd.get() as *mut std::ffi::c_void)
                }
                _ => None,
            }
        })
        .flatten()
}

/// Paint the title bar the app's background color (Windows 11
/// caption colors), instead of the system dark gray-blue the
/// dark theme alone gives. Older Windows rejects the
/// attributes and keeps the immersive dark title bar.
#[cfg(target_os = "windows")]
fn set_caption_colors(window: &slint::Window) {
    use std::ffi::c_void;

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut c_void,
            attribute: u32,
            value: *const c_void,
            size: u32,
        ) -> i32;
    }

    let Some(hwnd) = hwnd(window) else {
        return;
    };
    // DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
    // as COLORREFs (0x00BBGGRR; the grays read the same either
    // way).
    for (attribute, color) in [(34, 0x0020_2020_u32), (35, 0x0020_2020), (36, 0x00EE_EEEE)] {
        unsafe {
            DwmSetWindowAttribute(hwnd, attribute, (&raw const color).cast(), 4);
        }
    }
}

/// Set the title bar, taskbar, and task manager icons from
/// the icon embedded in the executable. winit registers its
/// window class without an icon, so without this the window
/// gets the default application icon; the runtime-set Slint
/// window icon, the alternative, loses its transparency
/// there (black corners and speckles).
#[cfg(target_os = "windows")]
fn set_window_icons(window: &slint::Window) {
    use std::ffi::c_void;
    use std::ptr;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn LoadImageW(
            instance: *mut c_void,
            name: *const u16,
            kind: u32,
            cx: i32,
            cy: i32,
            load: u32,
        ) -> *mut c_void;
        fn SendMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn GetSystemMetrics(index: i32) -> i32;
    }

    let Some(hwnd) = hwnd(window) else {
        return;
    };
    // The icon resource winresource embeds (ID 1), at the
    // system's small and big icon sizes, so each surface gets
    // the matching image from the .ico instead of a scaled
    // one. ICON_SMALL goes to the title bar, ICON_BIG to the
    // taskbar and task manager.
    for (which, cx, cy) in [(0_usize, 49, 50), (1, 11, 12)] {
        unsafe {
            let icon = LoadImageW(
                GetModuleHandleW(ptr::null()),
                ptr::with_exposed_provenance(1),
                1, // IMAGE_ICON
                GetSystemMetrics(cx),
                GetSystemMetrics(cy),
                0,
            );
            if !icon.is_null() {
                SendMessageW(hwnd, 0x0080, which, icon as isize); // WM_SETICON
            }
        }
    }
}

/// Make the title bar the app's background color: a
/// transparent title bar over a window background of the same
/// gray, instead of the system dark title bar.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)] // objc 0.2 macros test cfg(cargo-clippy)
fn match_title_bar_to_background(window: &slint::Window) {
    use objc::{class, msg_send, runtime::Object, sel, sel_impl};
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Some(ns_view) = window
        .with_winit_window(|winit_window| {
            match winit_window.window_handle().map(|handle| handle.as_raw()) {
                Ok(RawWindowHandle::AppKit(handle)) => Some(handle.ns_view.as_ptr()),
                _ => None,
            }
        })
        .flatten()
    else {
        return;
    };
    let gray = 32.0 / 255.0;
    unsafe {
        let ns_window: *mut Object = msg_send![ns_view.cast::<Object>(), window];
        let color: *mut Object = msg_send![
            class!(NSColor),
            colorWithSRGBRed: gray
            green: gray
            blue: gray
            alpha: 1.0
        ];
        let _: () = msg_send![ns_window, setBackgroundColor: color];
        let _: () = msg_send![ns_window, setTitlebarAppearsTransparent: true];
    }
}

fn main() -> Result<(), slint::PlatformError> {
    // The Wayland app_id / X11 WM_CLASS the desktop groups and
    // names the window by: the same identifier as the MPRIS
    // bus name and the macOS bundle ID.
    #[cfg(target_os = "linux")]
    let _ = slint::set_xdg_app_id("io.github.rusconn.loop-nest");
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
    window.set_ui_font_family(UI_FONT_FAMILY.into());
    // No Slint window icon on Windows: its transparency does
    // not survive in the title bar, taskbar, and task manager
    // (black corners and speckles). The icons there are set
    // from the executable's embedded icon instead, once the
    // native window exists.
    #[cfg(target_os = "windows")]
    window.set_window_icon(slint::Image::default());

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

    let (media, _media_timer) = media::wire_media(&window, &controller, &notifier);
    let tick = Rc::new(SyncTick {
        timer: Timer::default(),
        window: window.as_weak(),
        controller: controller.clone(),
        media,
    });

    wire_transport(&window, &controller, &notifier, &tick);

    wire_settings(&window, &controller, &notifier);

    wire_openers(&window, &controller, &model, &notifier);

    wire_search(&window, &controller, &model, &notifier);

    wire_drop(&window, &controller, &model, &notifier, &restorer);

    tick.run();

    let result = window.run();
    // Keyboard steps taken just before the quit still land.
    controller.borrow_mut().flush_deferred();
    result
}
