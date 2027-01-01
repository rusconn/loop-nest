//! Wiring window callbacks to the controller: transport,
//! settings sliders, search, openers and file drops.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use slint::{ComponentHandle, Timer, TimerMode, VecModel};

use loop_nest_app::{Controller, SaveTarget};
use loop_nest_core::{Pitch, Volume};
use loop_nest_store::Notice;

use crate::{
    Actions, AppWindow, Palette, TrackRow, geometry,
    notifier::Notifier,
    platform,
    sync::{SyncTick, apply_open, sync_transport, track_rows},
    text_edit::cocoa_key_edit,
};

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn to_percent(value: f32) -> u64 {
    value.round().max(0.0) as u64
}

fn snap_volume(value: f32) -> f32 {
    (value / 5.0).round() * 5.0
}

pub(crate) fn wire_scroll_hide(window: &AppWindow) {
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

pub(crate) fn wire_transport(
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

    window.global::<Actions>().on_toggle_playback({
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

    window.global::<Actions>().on_seek_relative({
        let controller = controller.clone();
        let tick = tick.clone();
        move |delta| {
            controller.borrow().seek_by(f64::from(delta));
            tick.run();
        }
    });
}

/// Apply a volume value live (slider drag or keyboard step):
/// snap to steps of 5, as in the Web version, reflect it in
/// the UI, and unmute — the value shown is what should be
/// heard. Returns the snapped value.
fn apply_volume(window: &AppWindow, controller: &Rc<RefCell<Controller>>, value: f32) -> f32 {
    let value = snap_volume(value);
    window.set_volume(value);
    let mut controller = controller.borrow_mut();
    if controller.muted() {
        controller.set_muted(false);
    }
    controller.apply_volume(Volume::new(to_percent(value)));
    value
}

/// Apply a pitch value live: snap to steps of 1 percent and
/// reflect it in the UI; the new rate applies at the
/// player's output. Returns the snapped value.
fn apply_pitch(window: &AppWindow, controller: &Rc<RefCell<Controller>>, value: f32) -> f32 {
    let value = value.round();
    window.set_pitch(value);
    controller
        .borrow()
        .apply_pitch(Pitch::new(to_percent(value)));
    value
}

pub(crate) fn wire_settings(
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
            if let Some(window) = weak.upgrade() {
                apply_volume(&window, &controller, value);
            }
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

    window.on_pitch_changed({
        let controller = controller.clone();
        let weak = window.as_weak();
        move |value| {
            if let Some(window) = weak.upgrade() {
                apply_pitch(&window, &controller, value);
            }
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

    wire_stepped(window, controller, notifier, &volume_timer, &pitch_timer);

    window.global::<Actions>().on_toggle_mute({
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

fn wire_stepped(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    notifier: &Rc<Notifier>,
    volume_timer: &Rc<Timer>,
    pitch_timer: &Rc<Timer>,
) {
    // Keyboard steps apply like a slider drag's changed, but
    // persist through the deferred save: a key repeat burst
    // settles into one save instead of one per event.
    let mut volume_stepped = stepped_handler(
        window,
        controller,
        notifier,
        volume_timer,
        |value| Volume::new(to_percent(value)),
        Controller::defer_volume,
        Controller::commit_volume,
    );
    window.global::<Actions>().on_step_volume({
        let controller = controller.clone();
        let weak = window.as_weak();
        move |delta| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.set_adjusting(true);
            let value = apply_volume(
                &window,
                &controller,
                (window.get_volume() + delta).clamp(50.0, 150.0),
            );
            window.set_adjusting(false);
            volume_stepped(value);
        }
    });
    let mut pitch_stepped = stepped_handler(
        window,
        controller,
        notifier,
        pitch_timer,
        |value| Pitch::new(to_percent(value)),
        Controller::defer_pitch,
        Controller::commit_pitch,
    );
    window.global::<Actions>().on_step_pitch({
        let controller = controller.clone();
        let weak = window.as_weak();
        move |delta| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.set_adjusting(true);
            let value = apply_pitch(
                &window,
                &controller,
                (window.get_pitch() + delta).clamp(50.0, 150.0),
            );
            window.set_adjusting(false);
            pitch_stepped(value);
        }
    });
}

/// Keyboard steps defer their save in the controller; the
/// handler restarts the settle timer that commits it, so a
/// repeat burst lands as one save of the final value. Volume
/// and pitch differ only in how the stepped value converts
/// and which controller methods defer and commit it.
fn stepped_handler<T: Copy + 'static>(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    notifier: &Rc<Notifier>,
    timer: &Rc<Timer>,
    convert: fn(f32) -> T,
    defer: fn(&mut Controller, SaveTarget, T) -> Option<Notice>,
    commit: fn(&mut Controller) -> Option<Notice>,
) -> impl FnMut(f32) + 'static {
    let controller = controller.clone();
    let notifier = notifier.clone();
    let timer = timer.clone();
    let weak = window.as_weak();
    move |value| {
        let Some(target) = controller.borrow().save_target() else {
            return;
        };
        let notice = defer(&mut controller.borrow_mut(), target, convert(value));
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
                let notice = commit(&mut controller.borrow_mut());
                if let Some(notice) = notice
                    && let Some(window) = weak.upgrade()
                {
                    notifier.show(&window, &notice.to_string());
                }
            },
        );
    }
}

/// What a search session remembers from before the filter
/// was applied: where the list was scrolled, and which
/// track was loaded. Clearing the filter restores the
/// scroll position, unless a different track was played
/// from the results, which is brought into view instead.
pub(crate) struct SearchSession {
    saved_y: f32,
    loaded: Option<usize>,
}

/// Re-apply a query: filter the library and refresh the list.
/// Applying a filter scrolls to the top of its results, so
/// the first match (what Enter plays) is in view. Clearing
/// it restores the scroll position from before the search,
/// unless a track was played from the results: that track
/// keeps its screen position if it was visible, and is
/// centered otherwise.
pub(crate) fn apply_query(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    model: &Rc<VecModel<TrackRow>>,
    session: &Rc<RefCell<Option<SearchSession>>>,
    query: &str,
) {
    enum Scroll {
        Top,
        Restore(f32),
        Row { from: Option<usize>, to: usize },
    }
    let scroll = {
        let mut controller = controller.borrow_mut();
        let was_filtering = controller.is_filtering();
        // The loaded track's row in the filtered list, so the
        // UI can keep its screen position if it was visible.
        let from_row = if was_filtering {
            controller.current_index().and_then(|index| {
                controller
                    .visible()
                    .iter()
                    .position(|&visible| visible == index)
            })
        } else {
            None
        };
        let before = SearchSession {
            saved_y: window.get_list_content_y(),
            loaded: controller.current_index(),
        };
        controller.set_query(query);
        model.set_vec(track_rows(&controller));
        if controller.is_filtering() {
            if !was_filtering {
                *session.borrow_mut() = Some(before);
            }
            Some(Scroll::Top)
        } else if was_filtering {
            let session = session.borrow_mut().take();
            let played = controller
                .current_index()
                .filter(|&index| session.as_ref().is_none_or(|s| s.loaded != Some(index)));
            match (session, played) {
                (Some(session), None) => Some(Scroll::Restore(session.saved_y)),
                (_, Some(index)) => controller
                    .visible()
                    .iter()
                    .position(|&visible| visible == index)
                    .map(|to| Scroll::Row { from: from_row, to }),
                (None, None) => None,
            }
        } else {
            None
        }
    };
    match scroll {
        Some(Scroll::Top) => {
            window.set_scroll_to_top(true);
            window.set_scroll_to_saved(false);
            window.set_scroll_to_request(window.get_scroll_to_request() + 1);
        }
        Some(Scroll::Restore(saved_y)) => {
            window.set_scroll_to_top(false);
            window.set_scroll_to_saved(true);
            window.set_scroll_saved_y(saved_y);
            window.set_scroll_to_request(window.get_scroll_to_request() + 1);
        }
        Some(Scroll::Row { from, to }) => {
            window.set_scroll_to_top(false);
            window.set_scroll_to_saved(false);
            window
                .set_scroll_from_row(from.map_or(-1, |row| i32::try_from(row).unwrap_or(i32::MAX)));
            window.set_scroll_to_row(i32::try_from(to).unwrap_or(i32::MAX));
            window.set_scroll_to_request(window.get_scroll_to_request() + 1);
        }
        None => {}
    }
}

pub(crate) fn wire_search(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    model: &Rc<VecModel<TrackRow>>,
    notifier: &Rc<Notifier>,
    tick: &Rc<SyncTick>,
) {
    window.global::<Actions>().on_find({
        let weak = window.as_weak();
        move || {
            if let Some(window) = weak.upgrade() {
                window.set_search_focus_request(window.get_search_focus_request() + 1);
            }
        }
    });

    let session: Rc<RefCell<Option<SearchSession>>> = Rc::new(RefCell::new(None));
    window.on_search_edited({
        let controller = controller.clone();
        let model = model.clone();
        let session = session.clone();
        let weak = window.as_weak();
        move |text| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            apply_query(&window, &controller, &model, &session, text.as_str());
        }
    });

    // The search field's Cocoa key bindings: the edit is
    // computed here, then written back (the text through the
    // bound property, the selection through the UI function),
    // because a programmatic text change raises no `edited`.
    window.on_search_edit_key({
        let controller = controller.clone();
        let model = model.clone();
        let session = session.clone();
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
                apply_query(&window, &controller, &model, &session, new_text);
            }
            let anchor = i32::try_from(edit.anchor).unwrap_or(i32::MAX);
            let cursor = i32::try_from(edit.cursor).unwrap_or(i32::MAX);
            window.set_search_selection_anchor(anchor);
            window.set_search_selection_cursor(cursor);
            window.set_search_selection_request(window.get_search_selection_request() + 1);
        }
    });

    // Enter in the search field: play the first match (the UI
    // has already blurred the field by the time this runs).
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

pub(crate) fn wire_openers(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    model: &Rc<VecModel<TrackRow>>,
    notifier: &Rc<Notifier>,
    tick: &Rc<SyncTick>,
) {
    // The dialogs are asynchronous on every platform: a
    // synchronous one blocks the event loop, which Linux
    // desktops report as the app not responding. One dialog
    // at a time, shared by both openers.
    let dialog_open = Rc::new(Cell::new(false));

    window.global::<Actions>().on_open_folder({
        let controller = controller.clone();
        let model = model.clone();
        let tick = tick.clone();
        let dialog_open = dialog_open.clone();
        let weak = window.as_weak();
        move || {
            spawn_pick(
                &dialog_open,
                &weak,
                &controller,
                &model,
                &tick,
                rfd::AsyncFileDialog::new(),
                true,
            );
        }
    });

    window.global::<Actions>().on_add_files({
        let controller = controller.clone();
        let model = model.clone();
        let tick = tick.clone();
        let dialog_open = dialog_open.clone();
        let weak = window.as_weak();
        move || {
            spawn_pick(
                &dialog_open,
                &weak,
                &controller,
                &model,
                &tick,
                rfd::AsyncFileDialog::new()
                    .add_filter("Audio", &["ogg", "mp3", "wav", "m4a", "flac"]),
                false,
            );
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

/// Show one picker dialog and apply what it returns. The
/// parent window is set so the dialog stays attached to the
/// app window instead of falling behind it.
fn spawn_pick(
    dialog_open: &Rc<Cell<bool>>,
    weak: &slint::Weak<AppWindow>,
    controller: &Rc<RefCell<Controller>>,
    model: &Rc<VecModel<TrackRow>>,
    tick: &Rc<SyncTick>,
    dialog: rfd::AsyncFileDialog,
    folders: bool,
) {
    if dialog_open.replace(true) {
        return;
    }
    let controller = controller.clone();
    let model = model.clone();
    let tick = tick.clone();
    let open_flag = dialog_open.clone();
    let weak = weak.clone();
    if slint::spawn_local(async move {
        let parent = weak.upgrade().map(|window| window.window().window_handle());
        let mut dialog = dialog;
        if let Some(parent) = &parent {
            dialog = dialog.set_parent(parent);
        }
        let picked = if folders {
            dialog.pick_folders().await
        } else {
            dialog.pick_files().await
        };
        open_flag.set(false);
        let (Some(picked), Some(window)) = (picked, weak.upgrade()) else {
            return;
        };
        let paths: Vec<PathBuf> = picked
            .iter()
            .map(|handle| handle.path().to_path_buf())
            .collect();
        apply_open(&window, &controller, &model, |controller| {
            controller.open_paths(&paths);
        });
        tick.run();
    })
    .is_err()
    {
        dialog_open.set(false);
    }
}

/// The search field's winit-side handling: track the cursor
/// for click-outside-to-blur, and intercept Ctrl-[ (the
/// focused text field accepts the key before it can bubble
/// to a key scope; below Slint the physical Control key also
/// reports as itself, not as Slint's `meta`).
/// Returns true when the event was consumed here and must
/// not reach Slint: the Ctrl-[ that blurs the search field
/// would otherwise continue to the key scope, whose own
/// Ctrl-[ closes an open popup on the same press instead of
/// one layer at a time.
fn handle_search_event(
    window: &slint::Window,
    weak: &slint::Weak<AppWindow>,
    event: &slint::winit_030::winit::event::WindowEvent,
    modifiers: &Cell<slint::winit_030::winit::keyboard::ModifiersState>,
    cursor: &Cell<(f64, f64)>,
) -> bool {
    use slint::winit_030::winit::{
        event::{ElementState, KeyEvent, MouseButton, WindowEvent},
        keyboard::Key,
    };

    match event {
        WindowEvent::CursorMoved { position, .. } => {
            let scale = f64::from(window.scale_factor());
            cursor.set((position.x / scale, position.y / scale));
        }
        // A click anywhere outside the search pill leaves the
        // field, as Esc does; the click itself still lands
        // where it was aimed.
        WindowEvent::MouseInput {
            state: ElementState::Pressed,
            button: MouseButton::Left,
            ..
        } => {
            if let Some(window) = weak.upgrade() {
                blur_search_outside(&window, cursor.get());
            }
        }
        WindowEvent::ModifiersChanged(changed) => {
            modifiers.set(changed.state());
        }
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
                && window.get_search_field_focused()
            {
                window.set_search_blur_request(window.get_search_blur_request() + 1);
                return true;
            }
        }
        _ => {}
    }
    false
}

/// Blur the search field when a click lands outside its pill.
fn blur_search_outside(window: &AppWindow, cursor: (f64, f64)) {
    if !window.get_search_field_focused() {
        return;
    }
    let (x, y) = cursor;
    let left = f64::from(window.get_search_x());
    let top = f64::from(window.get_search_y());
    let right = left + f64::from(window.get_search_width());
    let bottom = top + f64::from(window.get_search_height());
    if x < left || x > right || y < top || y > bottom {
        window.set_search_blur_request(window.get_search_blur_request() + 1);
    }
}

/// Feed the palette the pointer position and window size
/// (logical pixels), for the pills' hover rectangles.
#[allow(clippy::cast_possible_truncation)]
fn update_pointer(window: &AppWindow, x: f64, y: f64) {
    let scale = f64::from(window.window().scale_factor());
    let palette = window.global::<Palette>();
    palette.set_pointer_x((x / scale) as f32);
    palette.set_pointer_y((y / scale) as f32);
}

// External file drops arrive as winit events (HoveredFile /
// DroppedFile, one per file): Slint's DropArea only sees drags
// that start inside the app in this version. The window's one
// winit hook also serves the geometry placement and the search
// field's Ctrl-[ close (see the match below).
pub(crate) fn wire_drop(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    model: &Rc<VecModel<TrackRow>>,
    restorer: &geometry::PositionRestorer,
    tick: &Rc<SyncTick>,
) {
    use slint::winit_030::{
        EventResult, WinitWindowAccessor,
        winit::{event::WindowEvent, keyboard::ModifiersState, window::Theme},
    };

    let pending: Rc<RefCell<Vec<PathBuf>>> = Rc::new(RefCell::new(Vec::new()));
    let timer = Rc::new(Timer::default());
    let modifiers = Rc::new(Cell::new(ModifiersState::empty()));
    let themed = Rc::new(Cell::new(false));
    let cursor = Rc::new(Cell::new((0.0_f64, 0.0_f64)));
    window.window().on_winit_window_event({
        let weak = window.as_weak();
        let pending = pending.clone();
        let timer = timer.clone();
        let modifiers = modifiers.clone();
        let controller = controller.clone();
        let model = model.clone();
        let restorer = restorer.clone();
        let themed = themed.clone();
        let cursor = cursor.clone();
        let tick = tick.clone();
        move |window, event| {
            // The filter runs before the event is handled (and
            // before the first frame is presented), with the
            // winit window already existing: the restored
            // position's one-shot placement hooks in here for
            // renderers that never call the rendering notifier.
            restorer.place(window);
            // The UI is dark whatever the system theme is, so
            // the window follows it instead of the system.
            if !themed.replace(true) {
                window.with_winit_window(|winit_window| {
                    winit_window.set_theme(Some(Theme::Dark));
                });
                platform::dress_window(window);
            }
            if handle_search_event(window, &weak, event, &modifiers, &cursor) {
                return EventResult::PreventDefault;
            }
            match event {
                WindowEvent::CursorMoved { position, .. } => {
                    if let Some(window) = weak.upgrade() {
                        update_pointer(&window, position.x, position.y);
                    }
                }
                WindowEvent::CursorLeft { .. } => {
                    if let Some(window) = weak.upgrade() {
                        update_pointer(&window, -1.0, -1.0);
                    }
                }
                WindowEvent::Focused(focused) => {
                    if let Some(window) = weak.upgrade() {
                        window.global::<Palette>().set_window_active(*focused);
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
