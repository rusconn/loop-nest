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

/// Push the track's metadata to the OS. souvlaki's Windows
/// backend only writes the fields that are present, so an
/// absent artist or album would keep the previous track's:
/// clear them with empty strings.
pub(crate) fn set_metadata(
    _artwork: &Artwork,
    controls: Option<&mut MediaControls>,
    track: &Track,
    title: &str,
) {
    if let Some(controls) = controls {
        let _ = controls.set_metadata(MediaMetadata {
            title: Some(title),
            artist: Some(track.metadata.artist.as_deref().unwrap_or("")),
            album: Some(track.metadata.album.as_deref().unwrap_or("")),
            duration: Some(Duration::from_secs_f64(track.duration_secs())),
            cover_url: None,
        });
    }
}

pub(crate) fn media_window(window: &AppWindow) -> MediaWindow {
    // souvlaki panics without an HWND on Windows, so creation
    // waits until the native window exists.
    match super::hwnd(window.window()) {
        Some(hwnd) => MediaWindow::Ready(Some(hwnd)),
        None => MediaWindow::NotReady,
    }
}
