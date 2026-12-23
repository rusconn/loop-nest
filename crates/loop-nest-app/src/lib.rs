//! `LoopNest`'s application layer: the player controller and library scanning.

mod controller;
mod library;
mod playback;
mod search;
mod settings;

pub use controller::Controller;
pub use settings::SaveTarget;

/// Called from a background thread when asynchronous work (a
/// registration scan, a loudness measurement) has produced
/// something for the controller's poll methods to take in.
/// The GUI wires it to its event loop; without it, the work is
/// still picked up by whatever periodic sync the GUI runs.
pub type Wake = std::sync::Arc<dyn Fn() + Send + Sync>;

/// The registered wake, shared with background threads. It is
/// a slot rather than a plain value because the startup
/// restore scan starts before the GUI registers its wake;
/// threads read the slot when they announce, so they pick up
/// a wake registered after they started.
pub(crate) type WakeSlot = std::sync::Arc<std::sync::Mutex<Option<Wake>>>;

pub(crate) fn notify(slot: &WakeSlot) {
    let wake = slot.lock().ok().and_then(|slot| slot.clone());
    if let Some(wake) = wake {
        wake();
    }
}
