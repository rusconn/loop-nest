//! `config.toml`: the app-wide settings

use std::{fs, io, path::Path};

use crate::Notice;
use loop_nest_core::Resampling;

pub struct ConfigStore {
    pub config: Config,
}

/// The app-wide settings. Every field has a default, so a missing
/// file, a missing table and a missing key all mean the same thing.
/// Keys this build does not know are reported on load instead of
/// failing the parse: a config written by a newer build stays
/// usable.
/// Loading reads key by key from the parsed table, so a value of
/// the wrong type costs only its own key (reported, default used),
/// never the whole file; only a syntax error does that.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Config {
    pub audio: AudioConfig,
    pub ui: UiConfig,
}

/// Audio playback settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AudioConfig {
    pub normalization: NormalizationConfig,
    pub resampling: ResamplingConfig,
}

/// Resampling settings.
#[derive(Debug, Clone, PartialEq)]
pub struct ResamplingConfig {
    /// The resampling method used for pitch changes and
    /// sample-rate conversion: `"linear"` or `"sinc"`. Kept as
    /// text so an unknown value can be reported and fall back
    /// instead of failing the whole parse; load normalizes it
    /// to a known value.
    pub method: String,
}

impl ResamplingConfig {
    /// The parsed method. Load has already normalized the text,
    /// so this only falls back for a hand-built config.
    #[must_use]
    pub fn method(&self) -> Resampling {
        self.method.parse().unwrap_or_default()
    }
}

impl Default for ResamplingConfig {
    fn default() -> Self {
        Self {
            method: default_resampling(),
        }
    }
}

/// Loudness normalization settings.
#[derive(Debug, Clone, PartialEq)]
pub struct NormalizationConfig {
    /// Measure each track on first play and level it to
    /// `target_lufs`. When false, tracks play at their own level
    /// and no measurement happens.
    pub enabled: bool,
    /// The integrated loudness playback is leveled to, in LUFS.
    /// Clamped to -24..=-10 on load.
    pub target_lufs: f64,
}

impl NormalizationConfig {
    pub const DEFAULT_TARGET_LUFS: f64 = -16.0;
    pub const MIN_TARGET_LUFS: f64 = -24.0;
    pub const MAX_TARGET_LUFS: f64 = -10.0;
}

impl Default for NormalizationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            target_lufs: Self::DEFAULT_TARGET_LUFS,
        }
    }
}

/// UI appearance settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UiConfig {
    pub font: FontConfig,
    pub icon: IconConfig,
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
    /// The font size in logical pixels. Clamped to 10..=14 on
    /// load: the layout's fixed row heights leave no room for
    /// larger text, and smaller stops being readable.
    pub size: f64,
    /// The font weight. Clamped to 100..=900 on load.
    pub weight: i64,
}

impl FontConfig {
    pub const DEFAULT_SIZE: f64 = 12.0;
    pub const MIN_SIZE: f64 = 10.0;
    pub const MAX_SIZE: f64 = 14.0;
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
        }
    }
}

/// Icon settings.
#[derive(Debug, Clone, PartialEq)]
pub struct IconConfig {
    /// The icon style: `"fill"` or `"line"`. Kept as text like
    /// the resampling name; load normalizes it to a known value.
    pub style: String,
}

impl Default for IconConfig {
    fn default() -> Self {
        Self {
            style: "fill".to_owned(),
        }
    }
}

fn default_resampling() -> String {
    Resampling::default().as_str().to_owned()
}

impl ConfigStore {
    #[must_use]
    pub fn load(path: &Path) -> (Self, Vec<Notice>) {
        let (config, notices) = match fs::read_to_string(path) {
            Ok(text) => match text.parse::<toml::Table>() {
                Ok(table) => {
                    let mut notices = Vec::new();
                    let (mut config, unknown) = extract(table, path, &mut notices);
                    if !unknown.is_empty() {
                        notices.push(Notice::ConfigUnknownKeys {
                            path: path.to_path_buf(),
                            keys: unknown,
                        });
                    }
                    adjust_values(&mut config, path, &mut notices);
                    (config, notices)
                }
                Err(_) => (
                    Config::default(),
                    vec![Notice::ConfigInvalid {
                        path: path.to_path_buf(),
                    }],
                ),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                (Config::default(), Vec::new())
            }
            Err(_) => (
                Config::default(),
                vec![Notice::ConfigUnreadable {
                    path: path.to_path_buf(),
                }],
            ),
        };
        (Self { config }, notices)
    }
}

/// Read the known settings out of the parsed table, key by key.
/// A value of the wrong type is reported and its default used;
/// everything else in the file still applies. What is left over
/// is the unknown keys.
fn extract(
    mut table: toml::Table,
    path: &Path,
    notices: &mut Vec<Notice>,
) -> (Config, Vec<String>) {
    let mut config = Config::default();
    let mut take = Take { path, notices };

    let mut audio = take.table(&mut table, "audio", "audio");
    let mut normalization = take.table(&mut audio, "normalization", "audio.normalization");
    if let Some(enabled) = take.value(
        &mut normalization,
        "enabled",
        "audio.normalization.enabled",
        "true",
        toml::Value::as_bool,
    ) {
        config.audio.normalization.enabled = enabled;
    }
    if let Some(target) = take.value(
        &mut normalization,
        "target_lufs",
        "audio.normalization.target_lufs",
        &NormalizationConfig::DEFAULT_TARGET_LUFS.to_string(),
        as_f64,
    ) {
        config.audio.normalization.target_lufs = target;
    }

    let mut resampling = take.table(&mut audio, "resampling", "audio.resampling");
    if let Some(method) = take.value(
        &mut resampling,
        "method",
        "audio.resampling.method",
        Resampling::default().as_str(),
        |v| v.as_str().map(str::to_owned),
    ) {
        config.audio.resampling.method = method;
    }

    let mut ui = take.table(&mut table, "ui", "ui");
    let mut font = take.table(&mut ui, "font", "ui.font");
    if let Some(family) = take.value(
        &mut font,
        "family",
        "ui.font.family",
        "the platform default",
        |v| v.as_str().map(str::to_owned),
    ) {
        config.ui.font.family = Some(family);
    }
    if let Some(size) = take.value(
        &mut font,
        "size",
        "ui.font.size",
        &FontConfig::DEFAULT_SIZE.to_string(),
        as_f64,
    ) {
        config.ui.font.size = size;
    }
    if let Some(weight) = take.value(
        &mut font,
        "weight",
        "ui.font.weight",
        &FontConfig::DEFAULT_WEIGHT.to_string(),
        toml::Value::as_integer,
    ) {
        config.ui.font.weight = weight;
    }

    let mut icon = take.table(&mut ui, "icon", "ui.icon");
    if let Some(style) = take.value(&mut icon, "style", "ui.icon.style", "fill", |v| {
        v.as_str().map(str::to_owned)
    }) {
        config.ui.icon.style = style;
    }

    // Whatever is left over is unknown to this build; report
    // the keys (top level first, then per table) and drop them.
    let mut unknown: Vec<String> = table.keys().cloned().collect();
    for (name, leftover) in [
        ("audio.normalization", normalization),
        ("audio.resampling", resampling),
        ("ui.font", font),
        ("ui.icon", icon),
        ("audio", audio),
        ("ui", ui),
    ] {
        unknown.extend(leftover.keys().map(|key| format!("{name}.{key}")));
    }
    (config, unknown)
}

/// The extraction context: where notices go.
struct Take<'a> {
    path: &'a Path,
    notices: &'a mut Vec<Notice>,
}

impl Take<'_> {
    /// Take a known table out of the top level. A non-table
    /// value under its name is reported and the defaults apply.
    fn table(&mut self, table: &mut toml::Table, name: &str, dotted: &str) -> toml::Table {
        match table.remove(name) {
            Some(toml::Value::Table(inner)) => inner,
            Some(value) => {
                invalid(self.path, dotted, &value, "the defaults", self.notices);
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
/// Bring every adjustable value into range, reporting what
/// changed. The file itself is never rewritten.
fn adjust_values(config: &mut Config, path: &Path, notices: &mut Vec<Notice>) {
    // A disabled loudness target is not in use, so adjusting it
    // silently keeps the notice for the launch that enables it.
    adjust_f64(
        &mut config.audio.normalization.target_lufs,
        NormalizationConfig::MIN_TARGET_LUFS,
        NormalizationConfig::MAX_TARGET_LUFS,
        NormalizationConfig::DEFAULT_TARGET_LUFS,
        "audio.normalization.target_lufs",
        path,
        notices,
        config.audio.normalization.enabled,
    );
    adjust_f64(
        &mut config.ui.font.size,
        FontConfig::MIN_SIZE,
        FontConfig::MAX_SIZE,
        FontConfig::DEFAULT_SIZE,
        "ui.font.size",
        path,
        notices,
        true,
    );
    adjust_i64(
        &mut config.ui.font.weight,
        FontConfig::MIN_WEIGHT,
        FontConfig::MAX_WEIGHT,
        "ui.font.weight",
        path,
        notices,
    );
    adjust_family(config, path, notices);
    adjust_resampling(config, path, notices);
    adjust_icon(config, path, notices);
}

/// An empty family name names no font, so it counts as unset and
/// the platform default applies. Surrounding whitespace is
/// trimmed for the same reason: it would only break the lookup.
fn adjust_family(config: &mut Config, path: &Path, notices: &mut Vec<Notice>) {
    let Some(family) = &config.ui.font.family else {
        return;
    };
    let trimmed = family.trim();
    if trimmed.is_empty() {
        notices.push(Notice::ConfigValueInvalid {
            path: path.to_path_buf(),
            key: "ui.font.family".to_owned(),
            found: format!("{family:?}"),
            used: "the platform default".to_owned(),
        });
        config.ui.font.family = None;
        return;
    }
    if trimmed != family {
        config.ui.font.family = Some(trimmed.to_owned());
    }
}

/// An unknown resampling name falls back to the default, the
/// same way an empty font family counts as unset.
fn adjust_resampling(config: &mut Config, path: &Path, notices: &mut Vec<Notice>) {
    if config.audio.resampling.method.parse::<Resampling>().is_ok() {
        return;
    }
    notices.push(Notice::ConfigValueInvalid {
        path: path.to_path_buf(),
        key: "audio.resampling.method".to_owned(),
        found: format!("{:?}", config.audio.resampling.method),
        used: Resampling::default().as_str().to_owned(),
    });
    config.audio.resampling.method = default_resampling();
}

/// An unknown icon style falls back to the default.
fn adjust_icon(config: &mut Config, path: &Path, notices: &mut Vec<Notice>) {
    if matches!(config.ui.icon.style.as_str(), "fill" | "line") {
        return;
    }
    notices.push(Notice::ConfigValueInvalid {
        path: path.to_path_buf(),
        key: "ui.icon.style".to_owned(),
        found: format!("{:?}", config.ui.icon.style),
        used: "fill".to_owned(),
    });
    "fill".clone_into(&mut config.ui.icon.style);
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

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::Notice;

    fn load(text: &str) -> (ConfigStore, Vec<Notice>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, text).unwrap();
        let (store, notices) = ConfigStore::load(&path);
        (store, notices, dir)
    }

    #[test]
    fn missing_file_loads_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let (store, notices) = ConfigStore::load(&path);
        assert_eq!(notices, Vec::new());
        assert_eq!(store.config, Config::default());
    }

    #[test]
    fn corrupt_file_is_left_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "this is [ not toml").unwrap();
        let (_store, notices) = ConfigStore::load(&path);
        assert_eq!(notices, vec![Notice::ConfigInvalid { path: path.clone() }]);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "this is [ not toml",
            "the file on disk must not change"
        );
    }

    #[test]
    fn loudness_settings_load_with_defaults_for_missing_keys() {
        let (store, notices, _dir) = load("[audio.normalization]\nenabled = false\n");
        assert_eq!(notices, Vec::new());
        assert!(!store.config.audio.normalization.enabled);
        assert_eq!(
            store.config.audio.normalization.target_lufs,
            NormalizationConfig::DEFAULT_TARGET_LUFS
        );

        // An integer target is accepted as a float.
        let (store, notices, _dir) = load("[audio.normalization]\ntarget_lufs = -14\n");
        assert_eq!(notices, Vec::new());
        assert!(store.config.audio.normalization.enabled);
        assert_eq!(store.config.audio.normalization.target_lufs, -14.0);
    }

    #[test]
    fn unknown_keys_are_reported_and_known_keys_still_apply() {
        let (store, notices, dir) = load(
            "future_option = 1\n\n[audio.normalization]\nenabled = false\ntaget_lufs = -14.0\n\n[ui.font]\nsize = 14\nfamly = \"Menlo\"\n",
        );
        assert!(
            !store.config.audio.normalization.enabled,
            "the known key applies"
        );
        assert_eq!(
            notices,
            vec![Notice::ConfigUnknownKeys {
                path: dir.path().join("config.toml"),
                keys: vec![
                    "future_option".to_owned(),
                    "audio.normalization.taget_lufs".to_owned(),
                    "ui.font.famly".to_owned(),
                ],
            }]
        );
    }

    #[test]
    fn target_lufs_is_clamped_to_the_supported_range() {
        for (written, used) in [(-40.0, -24.0), (18.0, -10.0)] {
            let (store, notices, dir) =
                load(&format!("[audio.normalization]\ntarget_lufs = {written}\n"));
            assert_eq!(store.config.audio.normalization.target_lufs, used);
            assert_eq!(
                notices,
                vec![Notice::ConfigValueClamped {
                    path: dir.path().join("config.toml"),
                    key: "audio.normalization.target_lufs".to_owned(),
                    found: written.to_string(),
                    used: used.to_string(),
                    min: "-24".to_owned(),
                    max: "-10".to_owned(),
                }]
            );
        }

        // The bounds themselves are accepted as written.
        for bound in [-24.0, -10.0] {
            let (store, notices, _dir) =
                load(&format!("[audio.normalization]\ntarget_lufs = {bound}\n"));
            assert_eq!(notices, Vec::new());
            assert_eq!(store.config.audio.normalization.target_lufs, bound);
        }
    }

    #[test]
    fn non_finite_target_lufs_falls_back_to_the_default() {
        for written in ["nan", "inf", "-inf"] {
            let (store, notices, _dir) =
                load(&format!("[audio.normalization]\ntarget_lufs = {written}\n"));
            assert_eq!(
                store.config.audio.normalization.target_lufs,
                NormalizationConfig::DEFAULT_TARGET_LUFS
            );
            assert_eq!(notices.len(), 1);
            assert!(matches!(notices[0], Notice::ConfigValueInvalid { .. }));
        }
    }
    #[test]
    fn target_adjustment_is_silent_when_normalization_is_disabled() {
        for (written, used) in [
            ("18", -10.0),
            ("nan", NormalizationConfig::DEFAULT_TARGET_LUFS),
        ] {
            let (store, notices, _dir) = load(&format!(
                "[audio.normalization]\nenabled = false\ntarget_lufs = {written}\n"
            ));
            assert_eq!(notices, Vec::new());
            assert_eq!(store.config.audio.normalization.target_lufs, used);
        }
    }
    #[test]
    fn font_settings_load_with_defaults_for_missing_keys() {
        let (store, notices, _dir) = load("[ui.font]\nfamily = \"HackGen\"\n");
        assert_eq!(notices, Vec::new());
        assert_eq!(store.config.ui.font.family.as_deref(), Some("HackGen"));
        assert_eq!(store.config.ui.font.size, FontConfig::DEFAULT_SIZE);
        assert_eq!(store.config.ui.font.weight, FontConfig::DEFAULT_WEIGHT);

        // An integer size is accepted as a float, and a fractional
        // size is kept as written.
        let (store, notices, _dir) = load("[ui.font]\nsize = 13.5\nweight = 400\n");
        assert_eq!(notices, Vec::new());
        assert_eq!(store.config.ui.font.family, None);
        assert_eq!(store.config.ui.font.size, 13.5);
        assert_eq!(store.config.ui.font.weight, 400);
    }

    #[test]
    fn font_size_and_weight_are_clamped_to_the_supported_range() {
        let (store, notices, dir) = load("[ui.font]\nsize = 20\nweight = 1000\n");
        assert_eq!(store.config.ui.font.size, FontConfig::MAX_SIZE);
        assert_eq!(store.config.ui.font.weight, FontConfig::MAX_WEIGHT);
        assert_eq!(
            notices,
            vec![
                Notice::ConfigValueClamped {
                    path: dir.path().join("config.toml"),
                    key: "ui.font.size".to_owned(),
                    found: "20".to_owned(),
                    used: "14".to_owned(),
                    min: "10".to_owned(),
                    max: "14".to_owned(),
                },
                Notice::ConfigValueClamped {
                    path: dir.path().join("config.toml"),
                    key: "ui.font.weight".to_owned(),
                    found: "1000".to_owned(),
                    used: "900".to_owned(),
                    min: "100".to_owned(),
                    max: "900".to_owned(),
                },
            ]
        );

        let (store, notices, _dir) = load("[ui.font]\nsize = 8\nweight = 50\n");
        assert_eq!(store.config.ui.font.size, FontConfig::MIN_SIZE);
        assert_eq!(store.config.ui.font.weight, FontConfig::MIN_WEIGHT);
        assert_eq!(notices.len(), 2);
    }

    #[test]
    fn non_finite_font_size_falls_back_to_the_default() {
        let (store, notices, _dir) = load("[ui.font]\nsize = nan\n");
        assert_eq!(store.config.ui.font.size, FontConfig::DEFAULT_SIZE);
        assert_eq!(notices.len(), 1);
        assert!(matches!(notices[0], Notice::ConfigValueInvalid { .. }));
    }

    #[test]
    fn empty_font_family_counts_as_unset() {
        let (store, notices, _dir) = load("[ui.font]\nfamily = \"  \"\n");
        assert_eq!(store.config.ui.font.family, None);
        assert_eq!(notices.len(), 1);
        assert!(matches!(notices[0], Notice::ConfigValueInvalid { .. }));

        let (store, notices, _dir) = load("[ui.font]\nfamily = \" Menlo \"\n");
        assert_eq!(store.config.ui.font.family.as_deref(), Some("Menlo"));
        assert_eq!(notices, Vec::new());
    }

    #[test]
    fn resampling_setting_loads_and_unknown_values_fall_back() {
        let (store, notices, _dir) = load("");
        assert_eq!(store.config.audio.resampling.method(), Resampling::Linear);
        assert_eq!(notices, Vec::new());

        let (store, notices, _dir) = load("[audio.resampling]\nmethod = \"sinc\"\n");
        assert_eq!(store.config.audio.resampling.method(), Resampling::Sinc);
        assert_eq!(notices, Vec::new());

        let (store, notices, _dir) = load("[audio.resampling]\nmethod = \"cubic\"\n");
        assert_eq!(store.config.audio.resampling.method(), Resampling::Linear);
        assert_eq!(notices.len(), 1);
        assert!(matches!(notices[0], Notice::ConfigValueInvalid { .. }));
    }

    #[test]
    fn wrong_typed_values_cost_only_their_own_key() {
        // weight as a float, enabled as a string: both fall back
        // to their defaults, the rest of the file still applies.
        let (store, notices, _dir) = load(
            "[audio.normalization]\nenabled = \"false\"\ntarget_lufs = -14.0\n\n[ui.font]\nweight = 600.0\nsize = 14.0\n",
        );
        assert!(
            store.config.audio.normalization.enabled,
            "the default applies"
        );
        assert_eq!(
            store.config.audio.normalization.target_lufs, -14.0,
            "known keys apply"
        );
        assert_eq!(store.config.ui.font.weight, FontConfig::DEFAULT_WEIGHT);
        assert_eq!(store.config.ui.font.size, 14.0);
        assert_eq!(notices.len(), 2);
        assert!(
            notices
                .iter()
                .all(|notice| matches!(notice, Notice::ConfigValueInvalid { .. }))
        );
    }

    #[test]
    fn a_wrong_typed_table_costs_only_itself() {
        let (store, notices, _dir) = load("audio = 5\n\n[ui.font]\nsize = 14.0\n");
        assert_eq!(
            store.config.audio.normalization,
            NormalizationConfig::default()
        );
        assert_eq!(store.config.ui.font.size, 14.0, "other tables still apply");
        assert_eq!(notices.len(), 1);
        assert!(matches!(notices[0], Notice::ConfigValueInvalid { .. }));
    }
}
