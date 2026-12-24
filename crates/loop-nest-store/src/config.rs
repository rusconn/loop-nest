//! `config.toml`: the app-wide settings

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use crate::{Notice, fileio};
use loop_nest_core::Resampling;

pub struct ConfigStore {
    path: PathBuf,
    pub config: Config,
    /// Whether settings may be written back. False only when
    /// the file could not be read or parsed at all: writing
    /// then would replace a file whose contents are unknown.
    /// Values that were adjusted on load (clamped, wrong
    /// type) do not block writing, because a write touches
    /// only the one key being changed.
    editable: bool,
}

/// The app-wide settings. Every field has a default, so a missing
/// file, a missing table and a missing key all mean the same thing.
/// Keys this build does not know are kept in `unknown` (and reported
/// on load) instead of failing the parse: a config written by a
/// newer build stays usable, and saving does not drop its keys.
/// Loading reads key by key from the parsed table, so a value of
/// the wrong type costs only its own key (reported, default used),
/// never the whole file; only a syntax error does that.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Config {
    pub loudness: LoudnessConfig,
    pub font: FontConfig,
    pub audio: AudioConfig,
    pub unknown: toml::Table,
}

/// Loudness normalization settings.
#[derive(Debug, Clone, PartialEq)]
pub struct LoudnessConfig {
    /// Measure each track on first play and level it to
    /// `target_lufs`. When false, tracks play at their own level
    /// and no measurement happens.
    pub enabled: bool,
    /// The integrated loudness playback is leveled to, in LUFS.
    /// Clamped to -30..=-6 on load.
    pub target_lufs: f64,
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

/// UI font settings. The whole UI uses one font, so these replace
/// the platform defaults outright.
#[derive(Debug, Clone, PartialEq)]
pub struct FontConfig {
    /// The font family name. None keeps the platform default
    /// (`Menlo` on macOS, `Consolas` on Windows,
    /// `DejaVu Sans Mono` on Linux). A name that matches no
    /// installed font falls back
    /// to a proportional font; a monospace family is assumed.
    pub family: Option<String>,
    /// The font size in logical pixels. Clamped to 10..=16 on
    /// load: the layout's fixed row heights leave no room for
    /// larger text, and smaller stops being readable.
    pub size: f64,
    /// The font weight. Clamped to 100..=900 on load.
    pub weight: i64,
    pub unknown: toml::Table,
}

impl FontConfig {
    pub const DEFAULT_SIZE: f64 = 13.0;
    pub const MIN_SIZE: f64 = 10.0;
    pub const MAX_SIZE: f64 = 16.0;
    pub const DEFAULT_WEIGHT: i64 = 600;
    pub const MIN_WEIGHT: i64 = 100;
    pub const MAX_WEIGHT: i64 = 900;
}

impl Default for FontConfig {
    fn default() -> Self {
        Self {
            family: None,
            size: Self::DEFAULT_SIZE,
            weight: Self::DEFAULT_WEIGHT,
            unknown: toml::Table::new(),
        }
    }
}

/// Audio playback settings.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioConfig {
    /// The resampling used for pitch changes and sample-rate
    /// conversion: `"linear"` or `"sinc"`. Kept as text so an
    /// unknown value can be reported and fall back instead of
    /// failing the whole parse; load normalizes it to a known
    /// value.
    pub resampling: String,
    pub unknown: toml::Table,
}

impl AudioConfig {
    /// The parsed resampling. Load has already normalized the
    /// text, so this only falls back for a hand-built config.
    #[must_use]
    pub fn resampling(&self) -> Resampling {
        self.resampling.parse().unwrap_or_default()
    }
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            resampling: default_resampling(),
            unknown: toml::Table::new(),
        }
    }
}

fn default_resampling() -> String {
    Resampling::default().as_str().to_owned()
}

impl ConfigStore {
    #[must_use]
    pub fn load(path: PathBuf) -> (Self, Vec<Notice>) {
        let (config, editable, notices) = match fs::read_to_string(&path) {
            Ok(text) => match text.parse::<toml::Table>() {
                Ok(table) => {
                    let mut notices = Vec::new();
                    let mut config = extract(table, &path, &mut notices);
                    let unknown = unknown_keys(&config);
                    if !unknown.is_empty() {
                        notices.push(Notice::ConfigUnknownKeys {
                            path: path.clone(),
                            keys: unknown,
                        });
                    }
                    adjust_values(&mut config, &path, &mut notices);
                    (config, true, notices)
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
                editable,
            },
            notices,
        )
    }

    /// Whether settings may be written back (see `editable`).
    #[must_use]
    pub fn editable(&self) -> bool {
        self.editable
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Create the file with a commented-out template of the
    /// current defaults when it does not exist yet, so the
    /// "open config file" action always has something to
    /// open. An existing file is left alone.
    #[must_use]
    pub fn ensure_file(&self) -> Option<Notice> {
        if self.path.exists() {
            return None;
        }
        fileio::write_preserving_symlink(&self.path, TEMPLATE.as_bytes())
            .err()
            .map(|_| Notice::ConfigSaveFailed {
                path: self.path.clone(),
            })
    }

    /// The setters below change one setting and write just
    /// that key back, preserving the rest of the file —
    /// comments, formatting and unknown keys included — so a
    /// hand-edited or dotfiles-managed config only ever diffs
    /// by the key that changed. Each returns the notice to
    /// show when the write failed; the in-memory value is
    /// updated either way, so the session uses what the user
    /// picked.
    pub fn set_loudness_enabled(&mut self, enabled: bool) -> Option<Notice> {
        self.config.loudness.enabled = enabled;
        self.write_key("loudness", "enabled", Some(enabled.into()))
    }

    pub fn set_target_lufs(&mut self, target_lufs: f64) -> Option<Notice> {
        self.config.loudness.target_lufs = target_lufs;
        self.write_key("loudness", "target_lufs", Some(target_lufs.into()))
    }

    /// None removes the key, returning to the platform default.
    pub fn set_font_family(&mut self, family: Option<String>) -> Option<Notice> {
        let value = family.as_deref().map(toml_edit::Value::from);
        self.config.font.family = family;
        self.write_key("font", "family", value)
    }

    pub fn set_font_size(&mut self, size: f64) -> Option<Notice> {
        self.config.font.size = size;
        self.write_key("font", "size", Some(size.into()))
    }

    pub fn set_font_weight(&mut self, weight: i64) -> Option<Notice> {
        self.config.font.weight = weight;
        self.write_key("font", "weight", Some(weight.into()))
    }

    pub fn set_resampling(&mut self, resampling: Resampling) -> Option<Notice> {
        resampling
            .as_str()
            .clone_into(&mut self.config.audio.resampling);
        self.write_key("audio", "resampling", Some(resampling.as_str().into()))
    }

    fn write_key(&self, table: &str, key: &str, value: Option<toml_edit::Value>) -> Option<Notice> {
        let failed = || {
            Some(Notice::ConfigSaveFailed {
                path: self.path.clone(),
            })
        };
        if !self.editable {
            return failed();
        }
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            Err(_) => return failed(),
        };
        let Ok(mut document) = text.parse::<toml_edit::DocumentMut>() else {
            return failed();
        };
        if !matches!(document.get(table), Some(toml_edit::Item::Table(_))) {
            // Missing, or a non-table value the load already
            // reported and defaulted: start the table fresh.
            document[table] = toml_edit::table();
        }
        let Some(toml_edit::Item::Table(inner)) = document.get_mut(table) else {
            return failed();
        };
        match value {
            Some(value) => {
                inner[key] = toml_edit::Item::Value(value);
            }
            None => {
                inner.remove(key);
            }
        }
        fileio::write_preserving_symlink(&self.path, document.to_string().as_bytes())
            .err()
            .and_then(|_| failed())
    }
}

/// Read the known settings out of the parsed table, key by key.
/// A value of the wrong type is reported and its default used;
/// everything else in the file still applies. What is left over
/// is the unknown keys, kept untouched by key-level writes.
fn extract(mut table: toml::Table, path: &Path, notices: &mut Vec<Notice>) -> Config {
    let mut config = Config::default();
    let mut take = Take { path, notices };

    let mut loudness = take.table(&mut table, "loudness");
    if let Some(enabled) = take.value(
        &mut loudness,
        "enabled",
        "loudness.enabled",
        "true",
        toml::Value::as_bool,
    ) {
        config.loudness.enabled = enabled;
    }
    if let Some(target) = take.value(
        &mut loudness,
        "target_lufs",
        "loudness.target_lufs",
        &LoudnessConfig::DEFAULT_TARGET_LUFS.to_string(),
        as_f64,
    ) {
        config.loudness.target_lufs = target;
    }
    config.loudness.unknown = loudness;

    let mut font = take.table(&mut table, "font");
    if let Some(family) = take.value(
        &mut font,
        "family",
        "font.family",
        "the platform default",
        |v| v.as_str().map(str::to_owned),
    ) {
        config.font.family = Some(family);
    }
    if let Some(size) = take.value(
        &mut font,
        "size",
        "font.size",
        &FontConfig::DEFAULT_SIZE.to_string(),
        as_f64,
    ) {
        config.font.size = size;
    }
    if let Some(weight) = take.value(
        &mut font,
        "weight",
        "font.weight",
        &FontConfig::DEFAULT_WEIGHT.to_string(),
        toml::Value::as_integer,
    ) {
        config.font.weight = weight;
    }
    config.font.unknown = font;

    let mut audio = take.table(&mut table, "audio");
    if let Some(resampling) = take.value(
        &mut audio,
        "resampling",
        "audio.resampling",
        Resampling::default().as_str(),
        |v| v.as_str().map(str::to_owned),
    ) {
        config.audio.resampling = resampling;
    }
    config.audio.unknown = audio;

    config.unknown = table;
    config
}

/// The extraction context: where notices go.
struct Take<'a> {
    path: &'a Path,
    notices: &'a mut Vec<Notice>,
}

impl Take<'_> {
    /// Take a known table out of the top level. A non-table
    /// value under its name is reported and the defaults apply.
    fn table(&mut self, table: &mut toml::Table, name: &str) -> toml::Table {
        match table.remove(name) {
            Some(toml::Value::Table(inner)) => inner,
            Some(value) => {
                invalid(self.path, name, &value, "the defaults", self.notices);
                toml::Table::new()
            }
            None => toml::Table::new(),
        }
    }

    /// Take one known setting out of its table, converting it
    /// to its type. A value the conversion rejects is reported
    /// (naming what is used instead) and yields None, leaving
    /// the default in place.
    fn value<T>(
        &mut self,
        table: &mut toml::Table,
        key: &str,
        dotted: &str,
        used: &str,
        convert: impl Fn(&toml::Value) -> Option<T>,
    ) -> Option<T> {
        let value = table.remove(key)?;
        let converted = convert(&value);
        if converted.is_none() {
            invalid(self.path, dotted, &value, used, self.notices);
        }
        converted
    }
}

/// A float setting accepts an integer as written (`-14` for
/// -14.0 LUFS, `13` for a 13px font); anything else is the
/// wrong type.
fn as_f64(value: &toml::Value) -> Option<f64> {
    value.as_float().or_else(|| {
        value.as_integer().map(|integer| {
            // Beyond i32 the exact value no longer matters: the
            // range adjustment clamps it either way.
            i32::try_from(integer).map_or(if integer > 0 { f64::MAX } else { f64::MIN }, f64::from)
        })
    })
}

fn invalid(path: &Path, key: &str, found: &toml::Value, used: &str, notices: &mut Vec<Notice>) {
    notices.push(Notice::ConfigValueInvalid {
        path: path.to_path_buf(),
        key: key.to_owned(),
        found: found.to_string(),
        used: used.to_owned(),
    });
}

/// The dotted paths of every key this build does not know, at the
/// top level and inside the known tables.
fn unknown_keys(config: &Config) -> Vec<String> {
    let mut keys: Vec<String> = config.unknown.keys().cloned().collect();
    keys.extend(
        config
            .loudness
            .unknown
            .keys()
            .map(|key| format!("loudness.{key}")),
    );
    keys.extend(config.font.unknown.keys().map(|key| format!("font.{key}")));
    keys.extend(
        config
            .audio
            .unknown
            .keys()
            .map(|key| format!("audio.{key}")),
    );
    keys
}

/// Bring every adjustable value into range, reporting what
/// changed. The file keeps what was written; only an explicit
/// change to that key overwrites it.
fn adjust_values(config: &mut Config, path: &Path, notices: &mut Vec<Notice>) {
    // A disabled loudness target is not in use, so adjusting it
    // silently keeps the notice for the launch that enables it.
    adjust_f64(
        &mut config.loudness.target_lufs,
        LoudnessConfig::MIN_TARGET_LUFS,
        LoudnessConfig::MAX_TARGET_LUFS,
        LoudnessConfig::DEFAULT_TARGET_LUFS,
        "loudness.target_lufs",
        path,
        notices,
        config.loudness.enabled,
    );
    adjust_f64(
        &mut config.font.size,
        FontConfig::MIN_SIZE,
        FontConfig::MAX_SIZE,
        FontConfig::DEFAULT_SIZE,
        "font.size",
        path,
        notices,
        true,
    );
    adjust_i64(
        &mut config.font.weight,
        FontConfig::MIN_WEIGHT,
        FontConfig::MAX_WEIGHT,
        "font.weight",
        path,
        notices,
    );
    adjust_family(config, path, notices);
    adjust_resampling(config, path, notices);
}

/// An empty family name names no font, so it counts as unset and
/// the platform default applies. Surrounding whitespace is
/// trimmed for the same reason: it would only break the lookup.
fn adjust_family(config: &mut Config, path: &Path, notices: &mut Vec<Notice>) {
    let Some(family) = &config.font.family else {
        return;
    };
    let trimmed = family.trim();
    if trimmed.is_empty() {
        notices.push(Notice::ConfigValueInvalid {
            path: path.to_path_buf(),
            key: "font.family".to_owned(),
            found: format!("{family:?}"),
            used: "the platform default".to_owned(),
        });
        config.font.family = None;
        return;
    }
    if trimmed != family {
        config.font.family = Some(trimmed.to_owned());
    }
}

/// An unknown resampling name falls back to the default, the
/// same way an empty font family counts as unset.
fn adjust_resampling(config: &mut Config, path: &Path, notices: &mut Vec<Notice>) {
    if config.audio.resampling.parse::<Resampling>().is_ok() {
        return;
    }
    notices.push(Notice::ConfigValueInvalid {
        path: path.to_path_buf(),
        key: "audio.resampling".to_owned(),
        found: format!("{:?}", config.audio.resampling),
        used: Resampling::default().as_str().to_owned(),
    });
    config.audio.resampling = default_resampling();
}

/// Bring a float setting into range, reporting what changed
/// when `report` is set. A non-finite value falls back to
/// `default`.
#[allow(clippy::too_many_arguments)]
fn adjust_f64(
    value: &mut f64,
    min: f64,
    max: f64,
    default: f64,
    key: &str,
    path: &Path,
    notices: &mut Vec<Notice>,
    report: bool,
) {
    let found = *value;
    if !found.is_finite() {
        *value = default;
        if report {
            notices.push(Notice::ConfigValueInvalid {
                path: path.to_path_buf(),
                key: key.to_owned(),
                found: found.to_string(),
                used: default.to_string(),
            });
        }
        return;
    }
    if !(min..=max).contains(&found) {
        let clamped = found.clamp(min, max);
        *value = clamped;
        if report {
            notices.push(Notice::ConfigValueClamped {
                path: path.to_path_buf(),
                key: key.to_owned(),
                found: found.to_string(),
                used: clamped.to_string(),
                min: min.to_string(),
                max: max.to_string(),
            });
        }
    }
}

/// Bring an integer setting into range, reporting what changed.
fn adjust_i64(
    value: &mut i64,
    min: i64,
    max: i64,
    key: &str,
    path: &Path,
    notices: &mut Vec<Notice>,
) {
    let found = *value;
    if !(min..=max).contains(&found) {
        let clamped = found.clamp(min, max);
        *value = clamped;
        notices.push(Notice::ConfigValueClamped {
            path: path.to_path_buf(),
            key: key.to_owned(),
            found: found.to_string(),
            used: clamped.to_string(),
            min: min.to_string(),
            max: max.to_string(),
        });
    }
}

/// The commented-out defaults written by `ensure_file`: every
/// setting at its default, inactive until uncommented.
const TEMPLATE: &str = "# LoopNest settings. Write only the settings you want to
# change; anything left out keeps its default.

# [loudness]
# enabled = true
# target_lufs = -18.0

# [font]
# family = \"Menlo\"
# size = 13.0
# weight = 600

# [audio]
# resampling = \"linear\"
";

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
        let (mut store, notices) = ConfigStore::load(path.clone());
        assert_eq!(notices, Vec::new());
        assert_eq!(store.config, Config::default());
        assert!(store.editable());
        assert_eq!(store.set_font_size(14.0), None);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "[font]\nsize = 14.0\n",
            "only the changed key is written"
        );
    }

    #[test]
    fn corrupt_file_is_left_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "this is [ not toml").unwrap();
        let (mut store, notices) = ConfigStore::load(path.clone());
        assert_eq!(notices, vec![Notice::ConfigInvalid { path: path.clone() }]);
        assert!(!store.editable());
        assert_eq!(
            store.set_font_size(14.0),
            Some(Notice::ConfigSaveFailed { path: path.clone() }),
            "writing is refused"
        );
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
        let (mut store, notices, dir) = load(
            "future_option = 1\n\n[loudness]\nenabled = false\ntaget_lufs = -14.0\n\n[font]\nsize = 14\nfamly = \"Menlo\"\n",
        );
        assert!(!store.config.loudness.enabled, "the known key applies");
        assert_eq!(
            notices,
            vec![Notice::ConfigUnknownKeys {
                path: dir.path().join("config.toml"),
                keys: vec![
                    "future_option".to_owned(),
                    "loudness.taget_lufs".to_owned(),
                    "font.famly".to_owned(),
                ],
            }]
        );

        // Writing a key keeps the unknown keys for the build
        // that knows them.
        assert!(store.editable());
        assert_eq!(store.set_font_size(15.0), None);
        let text = fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(text.contains("future_option"), "saved text: {text}");
        assert!(text.contains("taget_lufs"), "saved text: {text}");
        assert!(text.contains("famly"), "saved text: {text}");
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
            assert!(store.editable(), "an explicit change may overwrite");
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
            assert!(store.editable());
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
            assert!(store.editable(), "an explicit change may overwrite");
        }
    }
    #[test]
    fn font_settings_load_with_defaults_for_missing_keys() {
        let (store, notices, _dir) = load("[font]\nfamily = \"HackGen\"\n");
        assert_eq!(notices, Vec::new());
        assert_eq!(store.config.font.family.as_deref(), Some("HackGen"));
        assert_eq!(store.config.font.size, FontConfig::DEFAULT_SIZE);
        assert_eq!(store.config.font.weight, FontConfig::DEFAULT_WEIGHT);

        // An integer size is accepted as a float, and a fractional
        // size is kept as written.
        let (store, notices, _dir) = load("[font]\nsize = 13.5\nweight = 400\n");
        assert_eq!(notices, Vec::new());
        assert_eq!(store.config.font.family, None);
        assert_eq!(store.config.font.size, 13.5);
        assert_eq!(store.config.font.weight, 400);
    }

    #[test]
    fn font_size_and_weight_are_clamped_to_the_supported_range() {
        let (store, notices, dir) = load("[font]\nsize = 20\nweight = 1000\n");
        assert_eq!(store.config.font.size, FontConfig::MAX_SIZE);
        assert_eq!(store.config.font.weight, FontConfig::MAX_WEIGHT);
        assert_eq!(
            notices,
            vec![
                Notice::ConfigValueClamped {
                    path: dir.path().join("config.toml"),
                    key: "font.size".to_owned(),
                    found: "20".to_owned(),
                    used: "16".to_owned(),
                    min: "10".to_owned(),
                    max: "16".to_owned(),
                },
                Notice::ConfigValueClamped {
                    path: dir.path().join("config.toml"),
                    key: "font.weight".to_owned(),
                    found: "1000".to_owned(),
                    used: "900".to_owned(),
                    min: "100".to_owned(),
                    max: "900".to_owned(),
                },
            ]
        );
        assert!(store.editable(), "an explicit change may overwrite");

        let (store, notices, _dir) = load("[font]\nsize = 8\nweight = 50\n");
        assert_eq!(store.config.font.size, FontConfig::MIN_SIZE);
        assert_eq!(store.config.font.weight, FontConfig::MIN_WEIGHT);
        assert_eq!(notices.len(), 2);
    }

    #[test]
    fn non_finite_font_size_falls_back_to_the_default() {
        let (store, notices, _dir) = load("[font]\nsize = nan\n");
        assert_eq!(store.config.font.size, FontConfig::DEFAULT_SIZE);
        assert_eq!(notices.len(), 1);
        assert!(matches!(notices[0], Notice::ConfigValueInvalid { .. }));
        assert!(store.editable());
    }

    #[test]
    fn empty_font_family_counts_as_unset() {
        let (store, notices, _dir) = load("[font]\nfamily = \"  \"\n");
        assert_eq!(store.config.font.family, None);
        assert_eq!(notices.len(), 1);
        assert!(matches!(notices[0], Notice::ConfigValueInvalid { .. }));
        assert!(store.editable());

        let (store, notices, _dir) = load("[font]\nfamily = \" Menlo \"\n");
        assert_eq!(store.config.font.family.as_deref(), Some("Menlo"));
        assert_eq!(notices, Vec::new());
        assert!(store.editable(), "an explicit change may overwrite");
    }

    #[test]
    fn resampling_setting_loads_and_unknown_values_fall_back() {
        let (store, notices, _dir) = load("");
        assert_eq!(store.config.audio.resampling(), Resampling::Linear);
        assert_eq!(notices, Vec::new());

        let (store, notices, _dir) = load("[audio]\nresampling = \"sinc\"\n");
        assert_eq!(store.config.audio.resampling(), Resampling::Sinc);
        assert_eq!(notices, Vec::new());
        assert!(store.editable());

        let (store, notices, _dir) = load("[audio]\nresampling = \"cubic\"\n");
        assert_eq!(store.config.audio.resampling(), Resampling::Linear);
        assert_eq!(notices.len(), 1);
        assert!(matches!(notices[0], Notice::ConfigValueInvalid { .. }));
        assert!(store.editable());
    }

    #[test]
    fn wrong_typed_values_cost_only_their_own_key() {
        // weight as a float, enabled as a string: both fall back
        // to their defaults, the rest of the file still applies.
        let (store, notices, _dir) = load(
            "[loudness]\nenabled = \"false\"\ntarget_lufs = -14.0\n\n[font]\nweight = 600.0\nsize = 14.0\n",
        );
        assert!(store.config.loudness.enabled, "the default applies");
        assert_eq!(store.config.loudness.target_lufs, -14.0, "known keys apply");
        assert_eq!(store.config.font.weight, FontConfig::DEFAULT_WEIGHT);
        assert_eq!(store.config.font.size, 14.0);
        assert_eq!(notices.len(), 2);
        assert!(
            notices
                .iter()
                .all(|notice| matches!(notice, Notice::ConfigValueInvalid { .. }))
        );
        assert!(store.editable(), "an explicit change may overwrite");
    }

    #[test]
    fn a_wrong_typed_table_costs_only_itself() {
        let (store, notices, _dir) = load("loudness = 5\n\n[font]\nsize = 14.0\n");
        assert_eq!(store.config.loudness, LoudnessConfig::default());
        assert_eq!(store.config.font.size, 14.0, "other tables still apply");
        assert_eq!(notices.len(), 1);
        assert!(matches!(notices[0], Notice::ConfigValueInvalid { .. }));
        assert!(store.editable());
    }

    #[test]
    fn writing_a_key_preserves_comments_and_other_keys() {
        let (mut store, notices, dir) = load(
            "# my comment\n\n[font]\nsize = 14 # bigger\n\n[audio]\nresampling = \"linear\"\n",
        );
        assert_eq!(notices, Vec::new());
        assert_eq!(store.set_resampling(Resampling::Sinc), None);
        let text = fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(text.contains("# my comment"), "saved text: {text}");
        assert!(text.contains("size = 14 # bigger"), "saved text: {text}");
        assert!(text.contains("resampling = \"sinc\""), "saved text: {text}");
        assert!(!text.contains("target_lufs"), "no defaults written: {text}");
        assert!(!text.contains("weight"), "no defaults written: {text}");
    }

    #[test]
    fn an_explicit_change_overwrites_an_adjusted_value() {
        // size = 20 clamps to 16 on load; changing it in the
        // settings screen writes the new value over the 20.
        let (mut store, _notices, dir) = load("[font]\nsize = 20\n");
        assert_eq!(store.config.font.size, 16.0);
        assert_eq!(store.set_font_size(15.0), None);
        let text = fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(text.contains("size = 15.0"), "saved text: {text}");
    }

    #[test]
    fn clearing_the_family_removes_the_key() {
        let (mut store, _notices, dir) = load("[font]\nfamily = \"Menlo\"\nsize = 14\n");
        assert_eq!(store.set_font_family(None), None);
        let text = fs::read_to_string(dir.path().join("config.toml")).unwrap();
        assert!(!text.contains("family"), "saved text: {text}");
        assert!(text.contains("size = 14"), "saved text: {text}");
    }
}
