//! Where the settings files live.

use std::path::PathBuf;

#[cfg(not(windows))]
use std::{env, path::Path};

#[cfg(windows)]
use directories::ProjectDirs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_file: PathBuf,
    pub tracks_file: PathBuf,
    pub state_file: PathBuf,
}

#[must_use]
pub fn app_paths() -> Option<AppPaths> {
    #[cfg(windows)]
    {
        let dirs = ProjectDirs::from("io.github", "rusconn", "loop-nest")?;
        let config_dir = dirs.config_dir();
        let state_dir = dirs.state_dir().unwrap_or(config_dir);
        Some(AppPaths {
            config_file: config_dir.join("config.toml"),
            tracks_file: config_dir.join("tracks.json"),
            state_file: state_dir.join("state.json"),
        })
    }
    #[cfg(not(windows))]
    {
        // macOS follows the XDG layout too, so the files live at
        // the same paths as on Linux (dotfiles-friendly) instead of
        // under ~/Library/Application Support.
        xdg_paths(
            env::var("XDG_CONFIG_HOME").ok().as_deref(),
            env::var("XDG_STATE_HOME").ok().as_deref(),
            env::var("HOME").ok().as_deref(),
        )
    }
}

#[cfg(not(windows))]
fn xdg_paths(
    xdg_config: Option<&str>,
    xdg_state: Option<&str>,
    home: Option<&str>,
) -> Option<AppPaths> {
    let home = Path::new(home.filter(|value| !value.is_empty())?);
    let config_dir = xdg_dir(xdg_config, home, ".config").join("loop-nest");
    let state_dir = xdg_dir(xdg_state, home, ".local/state").join("loop-nest");
    Some(AppPaths {
        config_file: config_dir.join("config.toml"),
        tracks_file: config_dir.join("tracks.json"),
        state_file: state_dir.join("state.json"),
    })
}

/// An XDG base directory: the variable wins when it holds an
/// absolute path (the spec ignores relative values); otherwise
/// the default under the home directory.
#[cfg(not(windows))]
fn xdg_dir(var: Option<&str>, home: &Path, default: &str) -> PathBuf {
    match var {
        Some(value) if Path::new(value).is_absolute() => PathBuf::from(value),
        _ => home.join(default),
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    #[test]
    fn xdg_defaults_live_under_home() {
        let paths = xdg_paths(None, None, Some("/home/u")).unwrap();
        assert_eq!(
            paths.config_file,
            PathBuf::from("/home/u/.config/loop-nest/config.toml")
        );
        assert_eq!(
            paths.tracks_file,
            PathBuf::from("/home/u/.config/loop-nest/tracks.json")
        );
        assert_eq!(
            paths.state_file,
            PathBuf::from("/home/u/.local/state/loop-nest/state.json")
        );
    }

    #[test]
    fn xdg_variables_win_when_absolute() {
        let paths = xdg_paths(Some("/cfg"), Some("/state"), Some("/home/u")).unwrap();
        assert_eq!(
            paths.config_file,
            PathBuf::from("/cfg/loop-nest/config.toml")
        );
        assert_eq!(
            paths.state_file,
            PathBuf::from("/state/loop-nest/state.json")
        );
    }

    #[test]
    fn relative_or_empty_xdg_variables_are_ignored() {
        let paths = xdg_paths(Some("rel/cfg"), Some(""), Some("/home/u")).unwrap();
        assert_eq!(
            paths.config_file,
            PathBuf::from("/home/u/.config/loop-nest/config.toml")
        );
        assert_eq!(
            paths.state_file,
            PathBuf::from("/home/u/.local/state/loop-nest/state.json")
        );
    }

    #[test]
    fn no_home_no_paths() {
        assert_eq!(xdg_paths(None, None, None), None);
        assert_eq!(xdg_paths(None, None, Some("")), None);
    }
}
