use std::time::Duration;

use slint::ComponentHandle;
use souvlaki::{MediaControls, MediaMetadata};

use loop_nest_core::Track;

use crate::{AppWindow, platform::MediaWindow};

/// No artwork bridge on this platform; metadata goes through
/// souvlaki without a cover.
pub(crate) struct Artwork;

impl Artwork {
    pub(crate) fn new() -> Self {
        Self
    }
}

/// Push the track's metadata to the OS through souvlaki,
/// which replaces the whole metadata, so absent fields are
/// already cleared.
pub(crate) fn set_metadata(
    _artwork: &Artwork,
    controls: Option<&mut MediaControls>,
    track: &Track,
    title: &str,
) {
    if let Some(controls) = controls {
        let _ = controls.set_metadata(MediaMetadata {
            title: Some(title),
            artist: track.metadata.artist.as_deref(),
            album: track.metadata.album.as_deref(),
            duration: Some(Duration::from_secs_f64(track.duration_secs())),
            cover_url: None,
        });
    }
}

pub(crate) fn media_window(window: &AppWindow) -> MediaWindow {
    use slint::winit_030::WinitWindowAccessor;

    if window.window().with_winit_window(|_| ()).is_some() {
        MediaWindow::Ready(None)
    } else {
        MediaWindow::NotReady
    }
}
