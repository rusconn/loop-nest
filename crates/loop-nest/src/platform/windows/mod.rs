use crate::AppWindow;

pub(crate) mod media;

/// The platform's system monospace, by family name (see
/// ui-font-family in app-window.slint for why it is chosen
/// here). A missing family falls back to a proportional font,
/// so each name is the one its platform ships by default.
pub(crate) const UI_FONT_FAMILY: &str = "Consolas";

pub(crate) fn prepare() {}

/// No Slint window icon on Windows: its transparency does
/// not survive in the title bar, taskbar, and task manager
/// (black corners and speckles). The icons there are set
/// from the executable's embedded icon instead, once the
/// native window exists (see `dress_window`).
pub(crate) fn clear_window_icon(window: &AppWindow) {
    window.set_window_icon(slint::Image::default());
}

pub(crate) fn dress_window(window: &slint::Window) {
    set_caption_colors(window);
    set_window_icons(window);
}

/// The window's HWND, once the native window exists.
pub(crate) fn hwnd(window: &slint::Window) -> Option<*mut std::ffi::c_void> {
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    window
        .with_winit_window(|winit_window| {
            match winit_window.window_handle().map(|handle| handle.as_raw()) {
                Ok(RawWindowHandle::Win32(handle)) => {
                    Some(handle.hwnd.get() as *mut std::ffi::c_void)
                }
                _ => None,
            }
        })
        .flatten()
}

/// Paint the title bar the app's background color (Windows 11
/// caption colors), instead of the system dark gray-blue the
/// dark theme alone gives. Older Windows rejects the
/// attributes and keeps the immersive dark title bar.
fn set_caption_colors(window: &slint::Window) {
    use std::ffi::c_void;

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut c_void,
            attribute: u32,
            value: *const c_void,
            size: u32,
        ) -> i32;
    }

    let Some(hwnd) = hwnd(window) else {
        return;
    };
    // DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
    // as COLORREFs (0x00BBGGRR; the grays read the same either
    // way).
    for (attribute, color) in [(34, 0x0020_2020_u32), (35, 0x0020_2020), (36, 0x00EE_EEEE)] {
        unsafe {
            DwmSetWindowAttribute(hwnd, attribute, (&raw const color).cast(), 4);
        }
    }
}

/// Set the title bar, taskbar, and task manager icons from
/// the icon embedded in the executable. winit registers its
/// window class without an icon, so without this the window
/// gets the default application icon; the runtime-set Slint
/// window icon, the alternative, loses its transparency
/// there (black corners and speckles).
fn set_window_icons(window: &slint::Window) {
    use std::ffi::c_void;
    use std::ptr;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn LoadImageW(
            instance: *mut c_void,
            name: *const u16,
            kind: u32,
            cx: i32,
            cy: i32,
            load: u32,
        ) -> *mut c_void;
        fn SendMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn GetSystemMetrics(index: i32) -> i32;
    }

    let Some(hwnd) = hwnd(window) else {
        return;
    };
    // The icon resource winresource embeds (ID 1), at the
    // system's small and big icon sizes, so each surface gets
    // the matching image from the .ico instead of a scaled
    // one. ICON_SMALL goes to the title bar, ICON_BIG to the
    // taskbar and task manager.
    for (which, cx, cy) in [(0_usize, 49, 50), (1, 11, 12)] {
        unsafe {
            let icon = LoadImageW(
                GetModuleHandleW(ptr::null()),
                ptr::with_exposed_provenance(1),
                1, // IMAGE_ICON
                GetSystemMetrics(cx),
                GetSystemMetrics(cy),
                0,
            );
            if !icon.is_null() {
                SendMessageW(hwnd, 0x0080, which, icon as isize); // WM_SETICON
            }
        }
    }
}
