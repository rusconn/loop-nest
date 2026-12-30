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

/// Prefer the X11 backend (through `XWayland` on a Wayland
/// desktop) whenever an X server is reachable: winit's
/// Wayland backend has no file-drop support, and Wayland
/// clients cannot read or set their window position, so
/// drops and position restore only work on X11. Without a
/// `DISPLAY` there is no `XWayland` either, and the Wayland
/// backend is left to itself.
pub(crate) fn configure_backend(selector: slint::BackendSelector) -> slint::BackendSelector {
    use slint::winit_030::{
        SlintEvent,
        winit::{event_loop::EventLoop, platform::x11::EventLoopBuilderExtX11},
    };

    if std::env::var_os("DISPLAY").is_some_and(|display| !display.is_empty()) {
        let mut builder = EventLoop::<SlintEvent>::with_user_event();
        builder.with_x11();
        selector.with_winit_event_loop_builder(builder)
    } else {
        selector
    }
}

pub(crate) fn dress_window(_window: &slint::Window) {}
pub(crate) fn set_window_icon(window: &crate::AppWindow) {
    use slint::ComponentHandle;

    window.set_window_icon(window.global::<crate::LinuxIcon>().get_icon());
}
