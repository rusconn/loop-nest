use crate::AppWindow;

pub(crate) mod media;

/// The platform's system monospace, by family name (see
/// ui-font-family in app-window.slint for why it is chosen
/// here). A missing family falls back to a proportional font,
/// so each name is the one its platform ships by default.
pub(crate) const UI_FONT_FAMILY: &str = "Consolas";

const APP_USER_MODEL_ID: &str = "io.github.rusconn.loop-nest";

pub(crate) fn prepare() {
    set_app_user_model_id();
    ensure_start_menu_shortcut();
}

/// Name the process for the shell, so the media controls
/// resolve it through the Start-menu shortcut instead of
/// showing an unknown application.
fn set_app_user_model_id() {
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SetCurrentProcessExplicitAppUserModelID(id: *const u16) -> i32;
    }
    let id: Vec<u16> = APP_USER_MODEL_ID.encode_utf16().chain([0]).collect();
    unsafe {
        SetCurrentProcessExplicitAppUserModelID(id.as_ptr());
    }
}

/// Create or refresh the Start-menu shortcut carrying the
/// `AppUserModelID`. Best effort: failure only costs the
/// media controls their app name.
#[allow(clippy::too_many_lines)]
fn ensure_start_menu_shortcut() {
    use std::ffi::c_void;
    use std::ptr;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }
    #[repr(C)]
    struct PropertyKey {
        fmtid: Guid,
        pid: u32,
    }
    #[repr(C)]
    struct PropVariant {
        vt: u16,
        reserved1: u16,
        reserved2: u16,
        reserved3: u16,
        value: *mut u16,
        padding: usize,
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
        fn CoCreateInstance(
            clsid: *const Guid,
            outer: *mut c_void,
            context: u32,
            iid: *const Guid,
            object: *mut *mut c_void,
        ) -> i32;
        fn CoTaskMemFree(memory: *mut c_void);
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(
            folder: *const Guid,
            flags: u32,
            token: *mut c_void,
            path: *mut *mut u16,
        ) -> i32;
        fn SHChangeNotify(event: i32, flags: u32, item1: *const c_void, item2: *const c_void);
    }

    // CLSID_ShellLink, IID_IShellLinkW, IID_IPersistFile,
    // IID_IPropertyStore, FOLDERID_Programs,
    // PKEY_AppUserModel_ID.
    static CLSID_SHELL_LINK: Guid = Guid {
        data1: 0x0002_1401,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
    };
    static IID_SHELL_LINK_W: Guid = Guid {
        data1: 0x0002_14F9,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
    };
    static IID_PERSIST_FILE: Guid = Guid {
        data1: 0x0000_010B,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
    };
    static IID_PROPERTY_STORE: Guid = Guid {
        data1: 0x886D_8EEB,
        data2: 0x8CF2,
        data3: 0x4446,
        data4: [0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99],
    };
    static FOLDERID_PROGRAMS: Guid = Guid {
        data1: 0xA77F_5D77,
        data2: 0x2E2B,
        data3: 0x44C3,
        data4: [0xA6, 0xA2, 0xAB, 0xA6, 0x01, 0x05, 0x4A, 0x51],
    };
    static PKEY_APP_USER_MODEL_ID: PropertyKey = PropertyKey {
        fmtid: Guid {
            data1: 0x9F4C_2855,
            data2: 0x9F79,
            data3: 0x4B39,
            data4: [0xA8, 0xD0, 0xE1, 0xD4, 0x2D, 0xE1, 0xD5, 0xF3],
        },
        pid: 5,
    };

    type QueryInterface =
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32;
    type Release = unsafe extern "system" fn(*mut c_void) -> u32;
    type SetPath = unsafe extern "system" fn(*mut c_void, *const u16) -> i32;
    type Save = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32;
    type SetValue =
        unsafe extern "system" fn(*mut c_void, *const PropertyKey, *const PropVariant) -> i32;
    type Commit = unsafe extern "system" fn(*mut c_void) -> i32;

    unsafe fn vtable<T>(object: *mut c_void, index: usize) -> T {
        unsafe {
            let vtable = *(object.cast::<*const usize>());
            std::mem::transmute_copy(&*vtable.add(index))
        }
    }

    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    unsafe {
        CoInitializeEx(ptr::null_mut(), 2); // COINIT_APARTMENTTHREADED
        let mut programs: *mut u16 = ptr::null_mut();
        if SHGetKnownFolderPath(
            &raw const FOLDERID_PROGRAMS,
            0,
            ptr::null_mut(),
            &raw mut programs,
        ) < 0
        {
            return;
        }
        let mut length = 0;
        while *programs.add(length) != 0 {
            length += 1;
        }
        let programs_text = String::from_utf16_lossy(std::slice::from_raw_parts(programs, length));
        CoTaskMemFree(programs.cast());
        let link_path = format!("{programs_text}\\LoopNest.lnk");
        let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
        let exe_wide = wide(&exe.to_string_lossy());
        let link_wide = wide(&link_path);
        let id_wide = wide(APP_USER_MODEL_ID);

        let mut link: *mut c_void = ptr::null_mut();
        if CoCreateInstance(
            &raw const CLSID_SHELL_LINK,
            ptr::null_mut(),
            1, // CLSCTX_INPROC_SERVER
            &raw const IID_SHELL_LINK_W,
            &raw mut link,
        ) < 0
        {
            return;
        }
        // IShellLinkW::SetPath is vtable slot 20.
        vtable::<SetPath>(link, 20)(link, exe_wide.as_ptr());
        let query: QueryInterface = vtable(link, 0);
        let mut store: *mut c_void = ptr::null_mut();
        if query(link, &raw const IID_PROPERTY_STORE, &raw mut store) >= 0 {
            let variant = PropVariant {
                vt: 31, // VT_LPWSTR
                reserved1: 0,
                reserved2: 0,
                reserved3: 0,
                value: id_wide.as_ptr().cast_mut(),
                padding: 0,
            };
            // IPropertyStore::SetValue / Commit are slots 6 / 7.
            vtable::<SetValue>(store, 6)(
                store,
                &raw const PKEY_APP_USER_MODEL_ID,
                &raw const variant,
            );
            vtable::<Commit>(store, 7)(store);
            vtable::<Release>(store, 2)(store);
        }
        let mut file: *mut c_void = ptr::null_mut();
        if query(link, &raw const IID_PERSIST_FILE, &raw mut file) >= 0 {
            // IPersistFile::Save is vtable slot 6.
            vtable::<Save>(file, 6)(file, link_wide.as_ptr(), 1);
            vtable::<Release>(file, 2)(file);
        }
        vtable::<Release>(link, 2)(link);
        // SHCNE_CREATE, SHCNF_PATHW.
        SHChangeNotify(0x0000_0008, 0x0005, link_wide.as_ptr().cast(), ptr::null());
    }
}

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
