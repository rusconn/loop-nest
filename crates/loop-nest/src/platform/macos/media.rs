use std::time::Duration;

use slint::ComponentHandle;
use souvlaki::{MediaControls, MediaMetadata};

use loop_nest_core::Track;

use super::now_playing;
use crate::{AppWindow, platform::MediaWindow};

/// The app icon, offered to the OS as the Now Playing artwork:
/// most tracks have no artwork of their own, and an empty
/// artwork area looks broken.
static ICON_PNG: &[u8] = include_bytes!("../../../AppIcon-512.png");

/// The Now Playing artwork, built once (see `now_playing`).
/// Absent if it could not be built; metadata then goes
/// through souvlaki without a cover.
pub(crate) struct Artwork(Option<now_playing::Artwork>);

impl Artwork {
    pub(crate) fn new() -> Self {
        Self(now_playing::Artwork::new(ICON_PNG))
    }
}

/// Push the track's metadata to the OS, through the direct
/// bridge (see `now_playing`) when the artwork is available
/// and through souvlaki as the fallback.
pub(crate) fn set_metadata(
    artwork: &Artwork,
    controls: Option<&mut MediaControls>,
    track: &Track,
    title: &str,
) {
    if let Some(artwork) = &artwork.0 {
        now_playing::set_metadata(
            artwork,
            title,
            track.metadata.artist.as_deref(),
            track.metadata.album.as_deref(),
            track.duration_secs(),
        );
        return;
    }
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
