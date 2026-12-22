//! `config.toml`: the app-wide settings

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{Notice, fileio};

pub struct ConfigStore {
    path: PathBuf,
    pub config: Config,
    save_allowed: bool,
}

/// The app-wide settings. Every field has a default, so a missing
/// file, a missing table and a missing key all mean the same thing.
/// Keys this build does not know are kept in `unknown` (and reported
/// on load) instead of failing the parse: a config written by a
/// newer build stays usable, and saving does not drop its keys.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub loudness: LoudnessConfig,
    #[serde(flatten)]
    pub unknown: toml::Table,
}

/// Loudness normalization settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoudnessConfig {
    /// Measure each track on first play and level it to
    /// `target_lufs`. When false, tracks play at their own level
    /// and no measurement happens.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// The integrated loudness playback is leveled to, in LUFS.
    /// Clamped to -30..=-6 on load.
    #[serde(default = "default_target_lufs")]
    pub target_lufs: f64,
    #[serde(flatten)]
    pub unknown: toml::Table,
}

impl LoudnessConfig {
    pub const DEFAULT_TARGET_LUFS: f64 = -18.0;
    pub const MIN_TARGET_LUFS: f64 = -30.0;
    pub const MAX_TARGET_LUFS: f64 = -6.0;
}

impl Default for LoudnessConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            target_lufs: Self::DEFAULT_TARGET_LUFS,
            unknown: toml::Table::new(),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_target_lufs() -> f64 {
    LoudnessConfig::DEFAULT_TARGET_LUFS
}

impl ConfigStore {
    #[must_use]
    pub fn load(path: PathBuf) -> (Self, Vec<Notice>) {
        let (config, save_allowed, notices) = match fs::read_to_string(&path) {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(mut config) => {
                    let mut notices = Vec::new();
                    let unknown = unknown_keys(&config);
                    if !unknown.is_empty() {
                        notices.push(Notice::ConfigUnknownKeys {
                            path: path.clone(),
                            keys: unknown,
                        });
                    }
                    // A value that had to be adjusted is not written
                    // back: saving would silently replace what the
                    // user wrote with the adjusted value.
                    let save_allowed = adjust_target_lufs(&mut config, &path, &mut notices);
                    (config, save_allowed, notices)
                }
                Err(_) => (
                    Config::default(),
                    false,
                    vec![Notice::ConfigInvalid { path: path.clone() }],
                ),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                (Config::default(), true, Vec::new())
            }
            Err(_) => (
                Config::default(),
                false,
                vec![Notice::ConfigUnreadable { path: path.clone() }],
            ),
        };
        (
            Self {
                path,
                config,
                save_allowed,
            },
            notices,
        )
    }

    #[must_use]
    pub fn save(&self) -> Option<Notice> {
        if !self.save_allowed {
            return None;
        }
        let Ok(text) = toml::to_string(&self.config) else {
            return Some(Notice::ConfigSaveFailed {
                path: self.path.clone(),
            });
        };
        fileio::write_preserving_symlink(&self.path, text.as_bytes())
            .err()
            .map(|_| Notice::ConfigSaveFailed {
                path: self.path.clone(),
            })
    }
}

/// The dotted paths of every key this build does not know, at the
/// top level and inside `[loudness]`.
fn unknown_keys(config: &Config) -> Vec<String> {
    let mut keys: Vec<String> = config.unknown.keys().cloned().collect();
    keys.extend(
        config
            .loudness
            .unknown
            .keys()
            .map(|key| format!("loudness.{key}")),
    );
    keys
}

/// Bring `target_lufs` into range, reporting what changed when
/// normalization is enabled. A disabled target is not in use, so
/// adjusting it silently keeps the notice for the launch that
/// enables it. Returns whether the file may be saved over.
fn adjust_target_lufs(config: &mut Config, path: &Path, notices: &mut Vec<Notice>) -> bool {
    let target = config.loudness.target_lufs;
    let report = config.loudness.enabled;
    if !target.is_finite() {
        config.loudness.target_lufs = LoudnessConfig::DEFAULT_TARGET_LUFS;
        if report {
            notices.push(Notice::ConfigValueInvalid {
                path: path.to_path_buf(),
                key: "loudness.target_lufs".to_owned(),
                found: target.to_string(),
                used: LoudnessConfig::DEFAULT_TARGET_LUFS.to_string(),
            });
        }
        return false;
    }
    if !(LoudnessConfig::MIN_TARGET_LUFS..=LoudnessConfig::MAX_TARGET_LUFS).contains(&target) {
        let clamped = target.clamp(
            LoudnessConfig::MIN_TARGET_LUFS,
            LoudnessConfig::MAX_TARGET_LUFS,
        );
        config.loudness.target_lufs = clamped;
        if report {
            notices.push(Notice::ConfigValueClamped {
                path: path.to_path_buf(),
                key: "loudness.target_lufs".to_owned(),
                found: target.to_string(),
                used: clamped.to_string(),
                min: LoudnessConfig::MIN_TARGET_LUFS.to_string(),
                max: LoudnessConfig::MAX_TARGET_LUFS.to_string(),
            });
        }
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::Notice;

    fn load(text: &str) -> (ConfigStore, Vec<Notice>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, text).unwrap();
        let (store, notices) = ConfigStore::load(path);
        (store, notices, dir)
    }

    #[test]
    fn missing_file_loads_defaults_and_can_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let (store, notices) = ConfigStore::load(path.clone());
        assert_eq!(notices, Vec::new());
        assert_eq!(store.config, Config::default());
        assert!(store.save_allowed);
        assert_eq!(store.save(), None);
        assert!(path.exists(), "saving creates the file");
    }

    #[test]
    fn corrupt_file_is_left_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "this is [ not toml").unwrap();
        let (store, notices) = ConfigStore::load(path.clone());
        assert_eq!(notices, vec![Notice::ConfigInvalid { path: path.clone() }]);
        assert!(!store.save_allowed);
        assert_eq!(store.save(), None, "saving is refused");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "this is [ not toml",
            "the file on disk must not change"
        );
    }

    #[test]
    fn loudness_settings_load_with_defaults_for_missing_keys() {
        let (store, notices, _dir) = load("[loudness]\nenabled = false\n");
        assert_eq!(notices, Vec::new());
        assert!(!store.config.loudness.enabled);
        assert_eq!(
            store.config.loudness.target_lufs,
            LoudnessConfig::DEFAULT_TARGET_LUFS
        );

        // An integer target is accepted as a float.
        let (store, notices, _dir) = load("[loudness]\ntarget_lufs = -14\n");
        assert_eq!(notices, Vec::new());
        assert!(store.config.loudness.enabled);
        assert_eq!(store.config.loudness.target_lufs, -14.0);
    }

    #[test]
    fn unknown_keys_are_reported_and_known_keys_still_apply() {
        let (store, notices, dir) =
            load("future_option = 1\n\n[loudness]\nenabled = false\ntaget_lufs = -14.0\n");
        assert!(!store.config.loudness.enabled, "the known key applies");
        assert_eq!(
            notices,
            vec![Notice::ConfigUnknownKeys {
                path: dir.path().join("config.toml"),
                keys: vec!["future_option".to_owned(), "loudness.taget_lufs".to_owned(),],
            }]
        );

        // Saving keeps the unknown keys for the build that knows them.
        assert!(store.save_allowed);
        assert_eq!(store.save(), None);
        let text = fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(text.contains("future_option"), "saved text: {text}");
        assert!(text.contains("taget_lufs"), "saved text: {text}");
    }

    #[test]
    fn target_lufs_is_clamped_to_the_supported_range() {
        for (written, used) in [(-40.0, -30.0), (18.0, -6.0)] {
            let (store, notices, dir) = load(&format!("[loudness]\ntarget_lufs = {written}\n"));
            assert_eq!(store.config.loudness.target_lufs, used);
            assert_eq!(
                notices,
                vec![Notice::ConfigValueClamped {
                    path: dir.path().join("config.toml"),
                    key: "loudness.target_lufs".to_owned(),
                    found: written.to_string(),
                    used: used.to_string(),
                    min: "-30".to_owned(),
                    max: "-6".to_owned(),
                }]
            );
            assert!(!store.save_allowed, "the written value stays on disk");
        }

        // The bounds themselves are accepted as written.
        for bound in [-30.0, -6.0] {
            let (store, notices, _dir) = load(&format!("[loudness]\ntarget_lufs = {bound}\n"));
            assert_eq!(notices, Vec::new());
            assert_eq!(store.config.loudness.target_lufs, bound);
        }
    }

    #[test]
    fn non_finite_target_lufs_falls_back_to_the_default() {
        for written in ["nan", "inf", "-inf"] {
            let (store, notices, _dir) = load(&format!("[loudness]\ntarget_lufs = {written}\n"));
            assert_eq!(
                store.config.loudness.target_lufs,
                LoudnessConfig::DEFAULT_TARGET_LUFS
            );
            assert_eq!(notices.len(), 1);
            assert!(matches!(notices[0], Notice::ConfigValueInvalid { .. }));
            assert!(!store.save_allowed);
        }
    }
    #[test]
    fn target_adjustment_is_silent_when_normalization_is_disabled() {
        for (written, used) in [("18", -6.0), ("nan", LoudnessConfig::DEFAULT_TARGET_LUFS)] {
            let (store, notices, _dir) = load(&format!(
                "[loudness]\nenabled = false\ntarget_lufs = {written}\n"
            ));
            assert_eq!(notices, Vec::new());
            assert_eq!(store.config.loudness.target_lufs, used);
            assert!(!store.save_allowed, "the written value stays on disk");
        }
    }
}
