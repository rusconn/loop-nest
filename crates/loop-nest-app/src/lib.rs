//! `LoopNest`'s application layer: the player controller and library scanning.

mod controller;
mod library;

pub use controller::Controller;
pub use library::{ScanOutcome, scan_library};
