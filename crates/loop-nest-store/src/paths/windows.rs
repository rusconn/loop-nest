use directories::ProjectDirs;

use super::AppPaths;

pub(super) fn app_paths() -> Option<AppPaths> {
    let dirs = ProjectDirs::from("io.github", "rusconn", "loop-nest")?;
    let config_dir = dirs.config_dir();
    let state_dir = dirs.state_dir().unwrap_or(config_dir);
    Some(AppPaths {
        config_file: config_dir.join("config.toml"),
        tracks_file: config_dir.join("tracks.json"),
        library_file: state_dir.join("library.json"),
        window_file: state_dir.join("window.json"),
        fingerprints_file: dirs.cache_dir().join("fingerprints.json"),
        loudness_file: dirs.cache_dir().join("loudness.json"),
    })
}
