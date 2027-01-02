use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

use slint::ComponentHandle;
use souvlaki::{
    MediaControlEvent, MediaControls, MediaPlayback, MediaPosition, PlatformConfig, SeekDirection,
};

use loop_nest_app::Controller;
use loop_nest_core::{PlaybackState, Track};

use crate::platform::{MediaWindow, media as platform_media};
use crate::{
    AppWindow,
    notifier::Notifier,
    sync::{display_title, sync_transport},
};

/// OS media controls via souvlaki: events arrive on a channel
/// from souvlaki's own thread, which wakes the event loop to
/// drain them (see `wire_media`). The controls themselves are
/// created once the native window exists, because Windows
/// needs its HWND (see `media_window`).
pub(crate) struct Media {
    controls: RefCell<Option<MediaControls>>,
    failed: Cell<bool>,
    sender: mpsc::Sender<MediaControlEvent>,
    events: mpsc::Receiver<MediaControlEvent>,
    metadata_track: RefCell<Option<String>>,
    playback: RefCell<Option<PlaybackAnchor>>,
    /// Wakes the sync tick after an event, so its schedule
    /// follows the new state (a measurement to poll, the
    /// half-second grid) instead of the idle cadence. Set
    /// once the tick exists, which needs the media first.
    wake: RefCell<Option<Rc<dyn Fn()>>>,
}

/// The playback state last pushed to the OS, with the position
/// it was anchored at. The OS extrapolates the position from the
/// anchor, so pushing again is only needed when the state or the
/// track changes, or when the real position drifts away from the
/// extrapolation (a seek, a loop wrap, a non-1.0 pitch). Pushing
/// the live position at every sync makes the OS coalesce the
/// updates and delay the ones that matter, such as a track
/// change, by hundreds of milliseconds.
struct PlaybackAnchor {
    state: Option<PlaybackState>,
    track: Option<String>,
    position: f64,
    sent_at: Instant,
}

impl Media {
    fn new() -> Rc<Self> {
        let (sender, events) = mpsc::channel();
        Rc::new(Self {
            controls: RefCell::new(None),
            failed: Cell::new(false),
            sender,
            events,
            metadata_track: RefCell::new(None),
            playback: RefCell::new(None),
            wake: RefCell::new(None),
        })
    }

    /// Create the OS controls once the native window exists. A
    /// creation failure is final (no media controls this run),
    /// as it was when creation happened at startup.
    /// Whether control creation is still waiting for the
    /// native window, so the sync tick should keep retrying.
    pub(crate) fn needs_retry(&self) -> bool {
        self.controls.borrow().is_none() && !self.failed.get()
    }

    pub(crate) fn ensure_controls(&self, window: &AppWindow) {
        if self.controls.borrow().is_some() || self.failed.get() {
            return;
        }
        let MediaWindow::Ready(hwnd) = platform_media::media_window(window) else {
            return;
        };
        let config = PlatformConfig {
            dbus_name: "io.github.rusconn.loop-nest",
            display_name: "LoopNest",
            hwnd,
        };
        let created = MediaControls::new(config).and_then(|mut controls| {
            let sender = self.sender.clone();
            controls.attach(move |event| {
                let _ = sender.send(event);
                // Wake the UI thread to drain the channel. A
                // polling timer here cost about 1% CPU at idle
                // even at 100 ms, and added its period to the
                // media keys' latency.
                let _ = slint::invoke_from_event_loop(drain_events);
            })?;
            Ok(controls)
        });
        match created {
            Ok(controls) => *self.controls.borrow_mut() = Some(controls),
            Err(_) => self.failed.set(true),
        }
    }

    fn handle_events(
        &self,
        window: &AppWindow,
        controller: &Rc<RefCell<Controller>>,
        notifier: &Rc<Notifier>,
    ) {
        self.ensure_controls(window);
        let mut handled = false;
        while let Ok(event) = self.events.try_recv() {
            handled = true;
            let result = match event {
                MediaControlEvent::Play => {
                    controller.borrow_mut().play();
                    Ok(())
                }
                MediaControlEvent::Pause => {
                    controller.borrow_mut().pause();
                    Ok(())
                }
                MediaControlEvent::Toggle => controller.borrow_mut().toggle(),
                MediaControlEvent::Stop => {
                    controller.borrow_mut().stop();
                    Ok(())
                }
                MediaControlEvent::Next => controller.borrow_mut().next_track(),
                MediaControlEvent::Previous => controller.borrow_mut().previous_track(),
                MediaControlEvent::SetPosition(pos) => {
                    controller.borrow().seek_to(pos.0.as_secs_f64());
                    Ok(())
                }
                MediaControlEvent::SeekBy(direction, offset) => {
                    let delta = offset.as_secs_f64()
                        * match direction {
                            SeekDirection::Forward => 1.0,
                            SeekDirection::Backward => -1.0,
                        };
                    let controller = controller.borrow();
                    controller.seek_to((controller.position() + delta).max(0.0));
                    Ok(())
                }
                _ => Ok(()),
            };
            if let Err(error) = result {
                notifier.show(window, &error.to_string());
            }
        }
        // Sync only after actual events. The OS sync runs here
        // too, so the media controls reflect the action at once
        // instead of at the next tick.
        if handled {
            let controller = controller.borrow();
            sync_transport(window, &controller);
            self.sync(&controller);
            drop(controller);
            if let Some(wake) = self.wake.borrow().as_ref() {
                wake();
            }
        }
    }

    pub(crate) fn set_wake(&self, wake: Rc<dyn Fn()>) {
        *self.wake.borrow_mut() = Some(wake);
    }

    /// Push the track's metadata to the OS; how differs by
    /// platform (see `platform::media`).
    fn set_os_metadata(&self, track: &Track) {
        let title = display_title(track);
        platform_media::set_metadata(self.controls.borrow_mut().as_mut(), track, &title);
    }

    /// Push the current track's metadata and the playback state
    /// to the OS, when they changed.
    pub(crate) fn sync(&self, controller: &Controller) {
        // Until the controls exist there is nothing to push to,
        // and the anchors must stay untouched so the first sync
        // after creation sends the full state.
        if self.controls.borrow().is_none() {
            return;
        }
        let track_id = controller.current().map(|track| track.id.clone());
        if track_id != *self.metadata_track.borrow() {
            if let Some(track) = controller.current() {
                self.set_os_metadata(track);
            }
            self.metadata_track.borrow_mut().clone_from(&track_id);
        }
        let state = controller.playback_state();
        let position = controller.position();
        let rate = if state == Some(PlaybackState::Playing) {
            controller.current_settings().pitch.as_rate()
        } else {
            0.0
        };
        let due = match &*self.playback.borrow() {
            None => true,
            Some(anchor) => {
                let expected = anchor.position + anchor.sent_at.elapsed().as_secs_f64() * rate;
                anchor.state != state
                    || anchor.track != track_id
                    || (position - expected).abs() > 1.5
            }
        };
        if due {
            let playback = match state {
                Some(PlaybackState::Playing) => MediaPlayback::Playing {
                    progress: Some(MediaPosition(Duration::from_secs_f64(position))),
                },
                Some(PlaybackState::Paused) => MediaPlayback::Paused {
                    progress: Some(MediaPosition(Duration::from_secs_f64(position))),
                },
                _ => MediaPlayback::Stopped,
            };
            if let Some(controls) = self.controls.borrow_mut().as_mut() {
                let _ = controls.set_playback(playback);
            }
            *self.playback.borrow_mut() = Some(PlaybackAnchor {
                state,
                track: track_id,
                position,
                sent_at: Instant::now(),
            });
        }
    }
}

thread_local! {
    /// The drain handler `wire_media` registered, called on the
    /// UI thread through `invoke_from_event_loop`. It lives in
    /// a thread local because it captures the `Rc`s of the UI
    /// thread, which the souvlaki callback cannot hold.
    static DRAIN: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

fn drain_events() {
    let handler = DRAIN.with(|drain| drain.borrow().clone());
    if let Some(handler) = handler {
        handler();
    }
}

/// Register the handler that drains media-control events when
/// souvlaki wakes the event loop. Creating the controls is
/// left to the sync tick, which retries until the native
/// window exists.
pub(crate) fn wire_media(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    notifier: &Rc<Notifier>,
) -> Rc<Media> {
    let media = Media::new();
    let handler: Rc<dyn Fn()> = {
        let media = media.clone();
        let controller = controller.clone();
        let notifier = notifier.clone();
        let weak = window.as_weak();
        Rc::new(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            media.handle_events(&window, &controller, &notifier);
        })
    };
    DRAIN.with(|drain| *drain.borrow_mut() = Some(handler));
    media
}
