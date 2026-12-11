use std::env;

fn main() {
    slint_build::compile("ui/app.slint").expect("failed to compile the Slint UI");
    // The Now Playing bridge (src/now_playing.rs) calls the
    // MediaPlayer framework directly.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-lib=framework=MediaPlayer");
    }
    embed_windows_icon();
}

/// Embed the app icon in the .exe, so Explorer and the taskbar
/// show it. The resource compiler is a Windows tool and
/// distribution builds are native, so this runs on a Windows
/// host only; a cross check from another host skips the icon
/// instead of failing. (In a build script, cfg(windows) is
/// the host.)
#[cfg(windows)]
fn embed_windows_icon() {
    let mut resource = winresource::WindowsResource::new();
    resource.set_icon("AppIcon.ico");
    // The name Windows shows for the app (task manager, media
    // controls): the product name, not the package name
    // winresource defaults to.
    resource.set("ProductName", "LoopNest");
    resource.set("FileDescription", "LoopNest");
    resource
        .compile()
        .expect("failed to embed the Windows icon");
}

#[cfg(not(windows))]
fn embed_windows_icon() {}
