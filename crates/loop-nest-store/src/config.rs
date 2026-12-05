//! `config.toml`: the app-wide settings

use std::{fs, io, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Notice, fileio};

pub struct ConfigStore {
    path: PathBuf,
    pub config: Config,
    save_allowed: bool,
}

/// The app-wide settings. Starts empty on purpose: fields arrive with the
/// features that need them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {}

impl ConfigStore {
    #[must_use]
    pub fn load(path: PathBuf) -> (Self, Option<Notice>) {
        let (config, save_allowed, notice) = match fs::read_to_string(&path) {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(config) => (config, true, None),
                Err(_) => (
                    Config::default(),
                    false,
                    Some(Notice::ConfigInvalid { path: path.clone() }),
                ),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                (Config::default(), true, None)
            }
            Err(_) => (
                Config::default(),
                false,
                Some(Notice::ConfigUnreadable { path: path.clone() }),
            ),
        };
        (
            Self {
                path,
                config,
                save_allowed,
            },
            notice,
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

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::Notice;

    #[test]
    fn missing_file_loads_defaults_and_can_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let (store, notice) = ConfigStore::load(path.clone());
        assert_eq!(notice, None);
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
        let (store, notice) = ConfigStore::load(path.clone());
        assert_eq!(notice, Some(Notice::ConfigInvalid { path: path.clone() }));
        assert!(!store.save_allowed);
        assert_eq!(store.save(), None, "saving is refused");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "this is [ not toml",
            "the file on disk must not change"
        );
    }
}
