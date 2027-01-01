pub(crate) mod media;

/// The platform's system monospace, by family name (see
/// ui-font-family in app-window.slint for why it is chosen
/// here). A missing family falls back to a proportional font,
/// so each name is the one its platform ships by default.
pub(crate) const UI_FONT_FAMILY: &str = "DejaVu Sans Mono";

/// The frameless window's shape: edge resizing comes from
/// the in-window resize border, and the corners stay square
/// (the window is not composited with alpha here).
pub(crate) const RESIZE_BORDER: f32 = 6.0;
pub(crate) const CORNER_RADIUS: f32 = 0.0;

const APP_ID: &str = "io.github.rusconn.loop-nest";

pub(crate) fn prepare() {
    // The Wayland app_id / X11 WM_CLASS the desktop groups and
    // names the window by: the same identifier as the MPRIS
    // bus name and the macOS bundle ID.
    let _ = slint::set_xdg_app_id(APP_ID);
    ensure_desktop_entry();
}

/// Install a desktop entry and icon under the user's data
/// directory, so the desktop can name and icon the window
/// instead of showing an unknown application. The binary is
/// portable and can live anywhere, so the entry points at
/// the running executable and is refreshed when it moves.
/// Best effort: failure only costs the name and icon.
fn ensure_desktop_entry() {
    use std::{env, path::PathBuf};

    let data_home = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".local/share"))
        });
    let (Some(data_home), Ok(exe_path)) = (data_home, env::current_exe()) else {
        return;
    };

    let icon_path = data_home.join(format!("icons/hicolor/256x256/apps/{APP_ID}.png"));
    write_if_changed(&icon_path, include_bytes!("../../../AppIcon-256.png"));

    // Exec values are quoted with double quotes; those four
    // characters keep their meaning inside and are escaped,
    // and a literal % is written %% so it is not read as a
    // field code.
    let mut exe = String::new();
    for ch in exe_path.to_string_lossy().chars() {
        if matches!(ch, '"' | '$' | '`' | '\\') {
            exe.push('\\');
        }
        exe.push(ch);
        if ch == '%' {
            exe.push('%');
        }
    }
    let entry = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=LoopNest\n\
         Comment=Precise-loop music player\n\
         Exec=\"{exe}\"\n\
         Icon={APP_ID}\n\
         Terminal=false\n\
         Categories=AudioVideo;Audio;Player;\n\
         StartupWMClass={APP_ID}\n"
    );
    let entry_path = data_home.join(format!("applications/{APP_ID}.desktop"));
    write_if_changed(&entry_path, entry.as_bytes());
}

fn write_if_changed(path: &std::path::Path, contents: &[u8]) {
    use std::fs;

    if fs::read(path).is_ok_and(|existing| existing == contents) {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, contents);
}

/// Prefer the X11 backend (through `XWayland` on a Wayland
/// desktop) whenever `DISPLAY` is set: winit's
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
