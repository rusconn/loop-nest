use crate::AppWindow;

pub(crate) mod media;

/// The platform's system monospace, by family name (see
/// ui-font-family in app-window.slint for why it is chosen
/// here). A missing family falls back to a proportional font,
/// so each name is the one its platform ships by default.
pub(crate) const UI_FONT_FAMILY: &str = "DejaVu Sans Mono";

pub(crate) fn prepare() {
    // The Wayland app_id / X11 WM_CLASS the desktop groups and
    // names the window by: the same identifier as the MPRIS
    // bus name and the macOS bundle ID.
    let _ = slint::set_xdg_app_id("io.github.rusconn.loop-nest");
}

pub(crate) fn clear_window_icon(_window: &AppWindow) {}

pub(crate) fn dress_window(_window: &slint::Window) {}
