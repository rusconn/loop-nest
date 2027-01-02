pub(crate) mod media;

/// The platform's system monospace, by family name (see
/// ui-font-family in app-window.slint for why it is chosen
/// here). A missing family falls back to a proportional font,
/// so each name is the one its platform ships by default.
pub(crate) const UI_FONT_FAMILY: &str = "Menlo";

pub(crate) fn prepare() {}

pub(crate) fn configure_backend(selector: slint::BackendSelector) -> slint::BackendSelector {
    selector
}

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
pub(crate) fn set_window_icon(_window: &crate::AppWindow) {}

/// Run `callback` when the app is about to terminate.
/// Quitting (Cmd+Q, the Dock, logout) goes through
/// `NSApplication`'s `terminate:`, which neither asks the
/// window to close nor returns from the event loop, so
/// this notification is the last chance to save state.
#[allow(unexpected_cfgs)] // objc 0.2 macros test cfg(cargo-clippy)
pub(crate) fn on_terminate(callback: impl Fn() + 'static) {
    use std::cell::RefCell;

    use objc::{
        class,
        declare::ClassDecl,
        msg_send,
        runtime::{Object, Sel},
        sel, sel_impl,
    };

    // The notification arrives on the main thread, where
    // the callback's Rc state lives.
    thread_local! {
        static CALLBACK: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    }
    extern "C" fn will_terminate(_this: &Object, _sel: Sel, _notification: *mut Object) {
        CALLBACK.with(|slot| {
            if let Some(callback) = slot.borrow().as_ref() {
                callback();
            }
        });
    }

    let already = CALLBACK.with(|slot| slot.borrow().is_some());
    if already {
        return;
    }
    CALLBACK.with(|slot| *slot.borrow_mut() = Some(Box::new(callback)));

    unsafe {
        let Some(mut decl) = ClassDecl::new("LoopNestTerminateObserver", class!(NSObject)) else {
            return;
        };
        decl.add_method(
            sel!(willTerminate:),
            will_terminate as extern "C" fn(&Object, Sel, *mut Object),
        );
        let observer_class = decl.register();
        // Leaked on purpose: the observer lives as long as
        // the app does.
        let observer: *mut Object = msg_send![observer_class, alloc];
        let observer: *mut Object = msg_send![observer, init];
        let center: *mut Object = msg_send![class!(NSNotificationCenter), defaultCenter];
        let name: *mut Object = msg_send![
            class!(NSString),
            stringWithUTF8String: c"NSApplicationWillTerminateNotification".as_ptr()
        ];
        let _: () = msg_send![
            center,
            addObserver: observer
            selector: sel!(willTerminate:)
            name: name
            object: std::ptr::null_mut::<Object>()
        ];
    }
}
