//! `LoopNest`'s settings stores: the on-disk config, per-track
//! settings and local state.

mod cache;
mod config;
mod fileio;
mod notice;
mod paths;
mod state;
mod tracks;

pub use cache::{Cache, CacheStore};
pub use config::{AudioConfig, Config, ConfigStore, FontConfig, LoudnessConfig, UiConfig};
pub use notice::Notice;
pub use paths::{AppPaths, app_paths};
pub use state::{
    FingerprintRecord, LoudnessRecord, State, StateStore, WindowGeometry, modified_nanos,
};
pub use tracks::{TrackEntry, TracksStore};
