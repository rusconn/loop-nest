//! Everything that differs by platform, behind one small
//! surface: the rest of the GUI calls these without cfg of
//! its own, and each platform's directory holds its share,
//! including any submodules only that platform has.

use std::ffi::c_void;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "linux")]
use linux as imp;
#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(target_os = "windows")]
use windows as imp;

pub(crate) use imp::media;
pub(crate) use imp::{
    CORNER_RADIUS, RESIZE_BORDER, UI_FONT_FAMILY, configure_backend, dress_window, prepare,
    set_window_icon,
};

/// Whether the native window exists yet, and the handle the
/// media controls need from it.
pub(crate) enum MediaWindow {
    /// The native window has not been created yet (it appears
    /// when the event loop starts), so creation waits.
    NotReady,
    /// Ready, with the HWND on Windows (souvlaki panics
    /// without one) and no handle elsewhere.
    Ready(Option<*mut c_void>),
}
