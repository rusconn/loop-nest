//! Wiring window callbacks to the controller: transport,
//! settings sliders, search, openers and file drops.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use slint::{ComponentHandle, Timer, TimerMode, VecModel};

use loop_nest_app::Controller;
use loop_nest_core::{Pitch, Resampling, Volume};

use crate::{
    AppWindow, TrackRow, geometry,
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
pub(crate) fn apply_query(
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

pub(crate) fn wire_search(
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

pub(crate) fn wire_openers(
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
pub(crate) fn wire_drop(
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
                // Ctrl-[ closes the search field or the settings
                // screen, as Esc does.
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
                    if let Some(window) = weak.upgrade() {
                        if window.get_search_open() {
                            window.set_search_open(false);
                        } else if window.get_settings_open() {
                            window.set_settings_open(false);
                        }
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

/// The settings screen: values initialize from the config,
/// changes apply at once and save on release (sliders) or
/// immediately (toggle, choice, family on Enter). Font
/// changes preview live through the window's font properties.
pub(crate) fn wire_settings_screen(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    notifier: &Rc<Notifier>,
) {
    sync_settings_screen(window, controller);

    let show = {
        let window = window.as_weak();
        let notifier = notifier.clone();
        move |notice: Option<loop_nest_store::Notice>| {
            if let (Some(notice), Some(window)) = (notice, window.upgrade()) {
                notifier.show(&window, &notice.to_string());
            }
        }
    };

    {
        let controller = controller.clone();
        let show = show.clone();
        window.on_cfg_loudness_toggled(move |enabled| {
            show(controller.borrow_mut().set_loudness_enabled(enabled));
        });
    }
    {
        let controller = controller.clone();
        let show = show.clone();
        window.on_cfg_target_released(move |target| {
            show(controller.borrow_mut().set_target_lufs(f64::from(target)));
        });
    }
    {
        let controller = controller.clone();
        let show = show.clone();
        window.on_cfg_resampling_selected(move |high| {
            let resampling = if high {
                Resampling::Sinc
            } else {
                Resampling::Linear
            };
            show(controller.borrow_mut().set_resampling(resampling));
        });
    }
    wire_settings_font(window, controller, &show);
    {
        let controller = controller.clone();
        let show = show.clone();
        window.on_open_config(move || {
            let (path, notice) = controller.borrow().ensure_config_file();
            show(notice);
            platform::open_file(&path);
        });
    }
}

fn sync_settings_screen(window: &AppWindow, controller: &Rc<RefCell<Controller>>) {
    let controller = controller.borrow();
    let config = controller.config();
    window.set_settings_editable(controller.config_editable());
    window.set_cfg_loudness_enabled(config.loudness.enabled);
    #[allow(clippy::cast_possible_truncation)]
    window.set_cfg_target_lufs(config.loudness.target_lufs as f32);
    window.set_cfg_resampling_high(config.audio.resampling() == Resampling::Sinc);
    #[allow(clippy::cast_possible_truncation)]
    window.set_cfg_font_size(config.font.size as f32);
    #[allow(clippy::cast_precision_loss)]
    window.set_cfg_font_weight(config.font.weight as f32);
    window.set_app_version(env!("CARGO_PKG_VERSION").into());
}

fn wire_settings_font(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    show: &(impl Fn(Option<loop_nest_store::Notice>) + Clone + 'static),
) {
    let show = show.clone();
    {
        let window_weak = window.as_weak();
        window.on_cfg_size_changed(move |size| {
            if let Some(window) = window_weak.upgrade() {
                window.set_ui_font_size(size);
            }
        });
    }
    {
        let controller = controller.clone();
        let show = show.clone();
        window.on_cfg_size_released(move |size| {
            show(controller.borrow_mut().set_font_size(f64::from(size)));
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_cfg_weight_changed(move |weight| {
            if let Some(window) = window_weak.upgrade() {
                #[allow(clippy::cast_possible_truncation)]
                window.set_ui_font_weight(weight as i32);
            }
        });
    }
    {
        let controller = controller.clone();
        let show = show.clone();
        window.on_cfg_weight_released(move |weight| {
            #[allow(clippy::cast_possible_truncation)]
            show(controller.borrow_mut().set_font_weight(weight as i64));
        });
    }
}
