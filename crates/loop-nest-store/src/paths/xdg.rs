use std::{
    env,
    path::{Path, PathBuf},
};

use super::AppPaths;

/// macOS follows the XDG layout too, so the files live at
/// the same paths as on Linux (dotfiles-friendly) instead of
/// under ~/Library/Application Support.
pub(super) fn app_paths() -> Option<AppPaths> {
    xdg_paths(
        env::var("XDG_CONFIG_HOME").ok().as_deref(),
        env::var("XDG_STATE_HOME").ok().as_deref(),
        env::var("XDG_CACHE_HOME").ok().as_deref(),
        env::var("HOME").ok().as_deref(),
    )
}

pub(super) fn xdg_paths(
    xdg_config: Option<&str>,
    xdg_state: Option<&str>,
    xdg_cache: Option<&str>,
    home: Option<&str>,
) -> Option<AppPaths> {
    let home = Path::new(home.filter(|value| !value.is_empty())?);
    let config_dir = xdg_dir(xdg_config, home, ".config").join("loop-nest");
    let state_dir = xdg_dir(xdg_state, home, ".local/state").join("loop-nest");
    let cache_dir = xdg_dir(xdg_cache, home, ".cache").join("loop-nest");
    Some(AppPaths {
        config_file: config_dir.join("config.toml"),
        tracks_file: config_dir.join("tracks.json"),
        library_file: state_dir.join("library.json"),
        window_file: state_dir.join("window.json"),
        fingerprints_file: cache_dir.join("fingerprints.json"),
        loudness_file: cache_dir.join("loudness.json"),
    })
}

/// An XDG base directory: the variable wins when it holds an
/// absolute path (the spec ignores relative values); otherwise
/// the default under the home directory.
fn xdg_dir(var: Option<&str>, home: &Path, default: &str) -> PathBuf {
    match var {
        Some(value) if Path::new(value).is_absolute() => PathBuf::from(value),
        _ => home.join(default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_defaults_live_under_home() {
        let paths = xdg_paths(None, None, None, Some("/home/u")).unwrap();
        assert_eq!(
            paths.config_file,
            PathBuf::from("/home/u/.config/loop-nest/config.toml")
        );
        assert_eq!(
            paths.tracks_file,
            PathBuf::from("/home/u/.config/loop-nest/tracks.json")
        );
        assert_eq!(
            paths.library_file,
            PathBuf::from("/home/u/.local/state/loop-nest/library.json")
        );
        assert_eq!(
            paths.fingerprints_file,
            PathBuf::from("/home/u/.cache/loop-nest/fingerprints.json")
        );
        assert_eq!(
            paths.loudness_file,
            PathBuf::from("/home/u/.cache/loop-nest/loudness.json")
        );
    }

    #[test]
    fn xdg_variables_win_when_absolute() {
        let paths = xdg_paths(
            Some("/cfg"),
            Some("/state"),
            Some("/cache"),
            Some("/home/u"),
        )
        .unwrap();
        assert_eq!(
            paths.config_file,
            PathBuf::from("/cfg/loop-nest/config.toml")
        );
        assert_eq!(
            paths.library_file,
            PathBuf::from("/state/loop-nest/library.json")
        );
        assert_eq!(
            paths.fingerprints_file,
            PathBuf::from("/cache/loop-nest/fingerprints.json")
        );
    }

    #[test]
    fn relative_or_empty_xdg_variables_are_ignored() {
        let paths = xdg_paths(Some("rel/cfg"), Some(""), Some("rel"), Some("/home/u")).unwrap();
        assert_eq!(
            paths.config_file,
            PathBuf::from("/home/u/.config/loop-nest/config.toml")
        );
        assert_eq!(
            paths.library_file,
            PathBuf::from("/home/u/.local/state/loop-nest/library.json")
        );
    }

    #[test]
    fn no_home_no_paths() {
        assert_eq!(xdg_paths(None, None, None, None), None);
        assert_eq!(xdg_paths(None, None, None, Some("")), None);
    }
}
