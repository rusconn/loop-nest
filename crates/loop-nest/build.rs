use std::env;

fn main() {
    slint_build::compile("ui/app.slint").expect("failed to compile the Slint UI");
    // The Now Playing bridge (src/now_playing.rs) calls the
    // MediaPlayer framework directly.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-lib=framework=MediaPlayer");
    }
}
