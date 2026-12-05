//! Non-fatal problems the stores handled, for the GUI to show.

use std::{fmt, path::PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    ConfigUnreadable { path: PathBuf },
    ConfigInvalid { path: PathBuf },
    ConfigSaveFailed { path: PathBuf },
    TracksUnreadable { path: PathBuf },
    TracksQuarantined { from: PathBuf, to: PathBuf },
    TracksInvalid { path: PathBuf },
    TracksUnsupportedVersion { path: PathBuf, found: u32 },
    TracksSaveFailed { path: PathBuf },
}

impl fmt::Display for Notice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConfigUnreadable { path } => {
                write!(
                    f,
                    "could not read {}; using default settings",
                    path.display()
                )
            }
            Self::ConfigInvalid { path } => {
                write!(
                    f,
                    "{} could not be parsed; using default settings and leaving the file untouched",
                    path.display()
                )
            }
            Self::ConfigSaveFailed { path } => {
                write!(f, "could not save settings to {}", path.display())
            }
            Self::TracksUnreadable { path } => {
                write!(
                    f,
                    "could not read {}; starting with no per-track settings",
                    path.display()
                )
            }
            Self::TracksQuarantined { from, to } => {
                write!(
                    f,
                    "{} was corrupt and has been moved to {}; starting with no per-track settings",
                    from.display(),
                    to.display()
                )
            }
            Self::TracksInvalid { path } => {
                write!(
                    f,
                    "{} was corrupt; starting with no per-track settings",
                    path.display()
                )
            }
            Self::TracksUnsupportedVersion { path, found } => {
                write!(
                    f,
                    "{} uses format version {found}, which this LoopNest does not understand; leaving it untouched",
                    path.display()
                )
            }
            Self::TracksSaveFailed { path } => {
                write!(f, "could not save per-track settings to {}", path.display())
            }
        }
    }
}
