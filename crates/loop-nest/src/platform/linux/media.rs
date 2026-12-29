use std::time::Duration;

use slint::ComponentHandle;
use souvlaki::{MediaControls, MediaMetadata};

use loop_nest_core::Track;

use crate::{AppWindow, platform::MediaWindow};

/// Push the track's metadata to the OS through souvlaki,
/// which replaces the whole metadata, so absent fields are
/// already cleared.
pub(crate) fn set_metadata(controls: Option<&mut MediaControls>, track: &Track, title: &str) {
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
