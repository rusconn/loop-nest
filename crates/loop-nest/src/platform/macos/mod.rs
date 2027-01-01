pub(crate) mod media;

/// The platform's system monospace, by family name (see
/// ui-font-family in app-window.slint for why it is chosen
/// here). A missing family falls back to a proportional font,
/// so each name is the one its platform ships by default.
pub(crate) const UI_FONT_FAMILY: &str = "Menlo";

/// The frameless window's shape: macOS resizes a borderless
/// window natively from outside its edge (the in-window
/// resize border only drew a cursor that could not drag),
/// and composites the transparent corners, so the drawn
/// background can carry the standard window radius.
pub(crate) const RESIZE_BORDER: f32 = 0.0;
pub(crate) const CORNER_RADIUS: f32 = 16.0;

pub(crate) fn prepare() {}

pub(crate) fn configure_backend(selector: slint::BackendSelector) -> slint::BackendSelector {
    selector
}

pub(crate) fn dress_window(window: &slint::Window) {
    round_corners(window);
}

/// The native content view, once the window exists.
fn ns_view(window: &slint::Window) -> Option<*mut std::ffi::c_void> {
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    window
        .with_winit_window(|winit_window| {
            match winit_window.window_handle().map(|handle| handle.as_raw()) {
                Ok(RawWindowHandle::AppKit(handle)) => Some(handle.ns_view.as_ptr()),
                _ => None,
            }
        })
        .flatten()
}

/// Clip the content view's layer to the corner radius and
/// make `AppKit` derive the shadow from that shape. Clipping
/// at the layer is needed because the software renderer
/// presents through softbuffer, whose macOS backend drops
/// the alpha channel, so transparent corners drawn in the
/// UI would come out black. The window background stays
/// clear (winit sets it for transparent windows) so nothing
/// fills the clipped corners back in. Workaround: the
/// background color carries a trace of alpha so the clipped
/// corners still receive clicks. `AppKit` shows the resize
/// cursor over the whole frame, but lets clicks through
/// wherever the drawn alpha is zero, and offers no public
/// way to set the hit shape separately.
#[allow(unexpected_cfgs)] // objc 0.2 macros test cfg(cargo-clippy)
fn round_corners(window: &slint::Window) {
    use objc::{
        msg_send,
        runtime::{Class, Object},
        sel, sel_impl,
    };
    let Some(ns_view) = ns_view(window) else {
        return;
    };
    unsafe {
        let ns_view = ns_view.cast::<Object>();
        let _: () = msg_send![ns_view, setWantsLayer: true];
        let layer: *mut Object = msg_send![ns_view, layer];
        if !layer.is_null() {
            let _: () = msg_send![layer, setCornerRadius: f64::from(CORNER_RADIUS)];
            let _: () = msg_send![layer, setMasksToBounds: true];
        }
        let ns_window: *mut Object = msg_send![ns_view, window];
        if let Some(ns_color) = Class::get("NSColor") {
            let background: *mut Object =
                msg_send![ns_color, colorWithWhite: 0.0_f64 alpha: 0.01_f64];
            let _: () = msg_send![ns_window, setBackgroundColor: background];
        }
        let _: () = msg_send![ns_window, setHasShadow: true];
        let _: () = msg_send![ns_window, invalidateShadow];
    }
}
pub(crate) fn set_window_icon(_window: &crate::AppWindow) {}
