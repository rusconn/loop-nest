//! Where the settings files live.

use std::path::PathBuf;

#[cfg(windows)]
mod windows;
#[cfg(not(windows))]
mod xdg;

#[cfg(windows)]
use windows as imp;
#[cfg(not(windows))]
use xdg as imp;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_file: PathBuf,
    pub tracks_file: PathBuf,
    pub library_file: PathBuf,
    pub window_file: PathBuf,
    pub fingerprints_file: PathBuf,
    pub loudness_file: PathBuf,
}

#[must_use]
pub fn app_paths() -> Option<AppPaths> {
    imp::app_paths()
}
