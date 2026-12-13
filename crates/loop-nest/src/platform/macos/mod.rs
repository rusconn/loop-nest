use crate::AppWindow;

pub(crate) mod media;

#[allow(unexpected_cfgs)] // objc 0.2 macros test cfg(cargo-clippy)
pub(crate) mod now_playing;

/// The platform's system monospace, by family name (see
/// ui-font-family in app-window.slint for why it is chosen
/// here). A missing family falls back to a proportional font,
/// so each name is the one its platform ships by default.
pub(crate) const UI_FONT_FAMILY: &str = "Menlo";

pub(crate) fn prepare() {}

pub(crate) fn clear_window_icon(_window: &AppWindow) {}

pub(crate) fn dress_window(window: &slint::Window) {
    match_title_bar_to_background(window);
}

/// Make the title bar the app's background color: a
/// transparent title bar over a window background of the same
/// gray, instead of the system dark title bar.
#[allow(unexpected_cfgs)] // objc 0.2 macros test cfg(cargo-clippy)
fn match_title_bar_to_background(window: &slint::Window) {
    use objc::{class, msg_send, runtime::Object, sel, sel_impl};
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Some(ns_view) = window
        .with_winit_window(|winit_window| {
            match winit_window.window_handle().map(|handle| handle.as_raw()) {
                Ok(RawWindowHandle::AppKit(handle)) => Some(handle.ns_view.as_ptr()),
                _ => None,
            }
        })
        .flatten()
    else {
        return;
    };
    let gray = 32.0 / 255.0;
    unsafe {
        let ns_window: *mut Object = msg_send![ns_view.cast::<Object>(), window];
        let color: *mut Object = msg_send![
            class!(NSColor),
            colorWithSRGBRed: gray
            green: gray
            blue: gray
            alpha: 1.0
        ];
        let _: () = msg_send![ns_window, setBackgroundColor: color];
        let _: () = msg_send![ns_window, setTitlebarAppearsTransparent: true];
    }
}
