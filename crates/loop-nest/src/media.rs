use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

use slint::{ComponentHandle, Timer, TimerMode};
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};

use loop_nest_app::Controller;
use loop_nest_core::{PlaybackState, Track};

#[cfg(target_os = "macos")]
use crate::now_playing;
use crate::{AppWindow, Notifier, display_title, sync_transport};

/// The app icon, offered to the OS as the Now Playing artwork:
/// most tracks have no artwork of their own, and an empty
/// artwork area looks broken.
#[cfg(target_os = "macos")]
static ICON_PNG: &[u8] = include_bytes!("../AppIcon-512.png");

/// OS media controls via souvlaki: events arrive on a channel
/// from souvlaki's own thread and are drained on a timer. The
/// controls themselves are created once the native window
/// exists, because Windows needs its HWND (see `media_window`).
pub(crate) struct Media {
    controls: RefCell<Option<MediaControls>>,
    failed: Cell<bool>,
    sender: mpsc::Sender<MediaControlEvent>,
    events: mpsc::Receiver<MediaControlEvent>,
    metadata_track: RefCell<Option<String>>,
    playback: RefCell<Option<PlaybackAnchor>>,
    #[cfg(target_os = "macos")]
    artwork: Option<now_playing::Artwork>,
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
        #[cfg(target_os = "macos")]
        let artwork = now_playing::Artwork::new(ICON_PNG);
        Rc::new(Self {
            controls: RefCell::new(None),
            failed: Cell::new(false),
            sender,
            events,
            metadata_track: RefCell::new(None),
            playback: RefCell::new(None),
            #[cfg(target_os = "macos")]
            artwork,
        })
    }

    /// Create the OS controls once the native window exists. A
    /// creation failure is final (no media controls this run),
    /// as it was when creation happened at startup.
    fn ensure_controls(&self, window: &AppWindow) {
        if self.controls.borrow().is_some() || self.failed.get() {
            return;
        }
        let MediaWindow::Ready(hwnd) = media_window(window) else {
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
                    controller.borrow().play();
                    Ok(())
                }
                MediaControlEvent::Pause => {
                    controller.borrow().pause();
                    Ok(())
                }
                MediaControlEvent::Toggle => controller.borrow_mut().toggle(),
                MediaControlEvent::Stop => {
                    controller.borrow().stop();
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
        // Sync only after actual events: this runs on a 10 ms
        // timer, and an unconditional sync would move the seek
        // slider (and repaint the window) at that rate. The OS
        // sync runs here too, so the media controls reflect the
        // action at once instead of at the next 333 ms tick.
        if handled {
            let controller = controller.borrow();
            sync_transport(window, &controller);
            self.sync(&controller);
        }
    }

    /// Push the track's metadata to the OS. On macOS this goes
    /// through the direct bridge (see `now_playing`) when the
    /// artwork is available; elsewhere, and as the macOS
    /// fallback, souvlaki does it.
    fn set_os_metadata(&self, track: &Track) {
        let title = display_title(track);
        #[cfg(target_os = "macos")]
        if let Some(artwork) = &self.artwork {
            now_playing::set_metadata(
                artwork,
                &title,
                track.metadata.artist.as_deref(),
                track.metadata.album.as_deref(),
                track.duration_secs(),
            );
            return;
        }
        // souvlaki's Windows backend only writes the fields
        // that are present, so an absent artist or album would
        // keep the previous track's: clear them with empty
        // strings there. The other backends replace the whole
        // metadata, where absent already means cleared.
        #[cfg(target_os = "windows")]
        let (artist, album) = (
            Some(track.metadata.artist.as_deref().unwrap_or("")),
            Some(track.metadata.album.as_deref().unwrap_or("")),
        );
        #[cfg(not(target_os = "windows"))]
        let (artist, album) = (
            track.metadata.artist.as_deref(),
            track.metadata.album.as_deref(),
        );
        if let Some(controls) = self.controls.borrow_mut().as_mut() {
            let _ = controls.set_metadata(MediaMetadata {
                title: Some(&title),
                artist,
                album,
                duration: Some(Duration::from_secs_f64(track.duration_secs())),
                cover_url: None,
            });
        }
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

/// Whether the native window exists yet, and the handle the
/// media controls need from it.
enum MediaWindow {
    /// The native window has not been created yet (it appears
    /// when the event loop starts), so creation waits.
    NotReady,
    /// Ready, with the HWND on Windows (souvlaki panics
    /// without one) and no handle elsewhere.
    Ready(Option<*mut c_void>),
}

#[cfg(target_os = "windows")]
fn media_window(window: &AppWindow) -> MediaWindow {
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let hwnd = window
        .window()
        .with_winit_window(|winit_window| {
            match winit_window.window_handle().map(|handle| handle.as_raw()) {
                Ok(RawWindowHandle::Win32(handle)) => Some(handle.hwnd.get() as *mut c_void),
                _ => None,
            }
        })
        .flatten();
    match hwnd {
        Some(hwnd) => MediaWindow::Ready(Some(hwnd)),
        None => MediaWindow::NotReady,
    }
}

#[cfg(not(target_os = "windows"))]
fn media_window(window: &AppWindow) -> MediaWindow {
    use slint::winit_030::WinitWindowAccessor;

    if window.window().with_winit_window(|_| ()).is_some() {
        MediaWindow::Ready(None)
    } else {
        MediaWindow::NotReady
    }
}

/// Start the timer that creates the media controls (once the
/// native window exists) and drains their events. The timer is
/// returned because dropping it would stop it.
pub(crate) fn wire_media(
    window: &AppWindow,
    controller: &Rc<RefCell<Controller>>,
    notifier: &Rc<Notifier>,
) -> (Rc<Media>, Timer) {
    let media = Media::new();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(10), {
        let media = media.clone();
        let controller = controller.clone();
        let notifier = notifier.clone();
        let weak = window.as_weak();
        move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            media.handle_events(&window, &controller, &notifier);
        }
    });
    (media, timer)
}
