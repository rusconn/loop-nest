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
pub(crate) use imp::{UI_FONT_FAMILY, clear_window_icon, dress_window, prepare};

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

/// Open a file with the OS default application.
pub(crate) fn open_file(path: &std::path::Path) {
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = std::process::Command::new("open");
        command.arg(path);
        command
    };
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "start", ""]).arg(path);
        command
    };
    #[cfg(target_os = "linux")]
    let mut command = {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(path);
        command
    };
    let _ = command.spawn();
}
