//! LCH-042 settings and ordered realm records. SET-032 preserves unknown
//! fields on save, defaults wrong types and clamps numbers to their ranges.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::Path;

use cs_pack_core::{Limits, RealmId};
use cs_platform::fs::atomic_write;
use toml::{Table, Value};
use url::Url;

use crate::{read_bounded, realms::https_url, strings};

pub const MAX_SETTINGS_BYTES: usize = 256 * 1024;

/// LCH-002A's marker: the built-in realm URLs this launcher has added once.
/// An optional key, so `format = 1` files without it read as "none added".
const DEFAULT_REALMS_ADDED: &str = "default_realms_added";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OnPlay {
    #[default]
    Minimise,
    Close,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub language: String,
    pub bandwidth_kib: u32,
    pub connections: u32,
    pub on_play: OnPlay,
    pub download_tries: u32,
    pub download_retry_s: f64,
    pub limits: Limits,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: String::new(),
            bandwidth_kib: 0,
            connections: 8,
            on_play: OnPlay::Minimise,
            download_tries: 5,
            download_retry_s: 1.0,
            limits: Limits::default(),
        }
    }
}

impl Settings {
    pub fn effective_language<'a>(&'a self, os_first_preferred: Option<&'a str>) -> &'a str {
        if let Some(tag) = strings::supported_tag(&self.language) {
            return tag;
        }
        os_first_preferred
            .filter(|tag| {
                let mut parts = tag.split('-');
                parts.next().is_some_and(|first| {
                    (2..=8).contains(&first.len())
                        && first.bytes().all(|byte| byte.is_ascii_alphabetic())
                        && !first.eq_ignore_ascii_case("posix")
                }) && parts.all(|part| {
                    (1..=8).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
                })
            })
            .unwrap_or("en")
    }

    pub(crate) fn is_valid(&self) -> bool {
        let (table, download) = self.tables();
        let mut warnings = Vec::new();
        Self::read(table, download, &mut warnings);
        warnings.is_empty()
            && i64::try_from(self.limits.max_asset_size).is_ok()
            && i64::try_from(self.limits.max_manifest_size).is_ok()
            && i64::try_from(self.limits.max_assets_per_package).is_ok()
            && i64::try_from(self.limits.max_packages_per_release).is_ok()
    }

    fn tables(&self) -> (Table, Table) {
        let on_play = match self.on_play {
            OnPlay::Minimise => "minimise",
            OnPlay::Close => "close",
        };
        let table = Table::from_iter([
            ("language".to_owned(), Value::from(self.language.clone())),
            ("bandwidth_kib".to_owned(), Value::from(self.bandwidth_kib)),
            ("connections".to_owned(), Value::from(self.connections)),
            ("on_play".to_owned(), Value::from(on_play)),
        ]);
        let download = Table::from_iter([
            ("tries".to_owned(), Value::from(self.download_tries)),
            ("retry_s".to_owned(), Value::from(self.download_retry_s)),
            (
                "max_asset_bytes".to_owned(),
                count_value(self.limits.max_asset_size),
            ),
            (
                "max_manifest_bytes".to_owned(),
                count_value(self.limits.max_manifest_size),
            ),
            (
                "max_assets_per_package".to_owned(),
                count_value(self.limits.max_assets_per_package),
            ),
            (
                "max_packages_per_release".to_owned(),
                count_value(self.limits.max_packages_per_release),
            ),
        ]);
        (table, download)
    }

    fn read(
        mut root: Table,
        mut download: Table,
        warnings: &mut Vec<SettingsWarning>,
    ) -> (Self, Table, Table) {
        let defaults = Self::default();
        let settings = Self {
            language: read_field(
                &mut root,
                "language",
                "language",
                defaults.language,
                warnings,
                |v| {
                    let tag = v.as_str()?;
                    Some((
                        if tag.is_empty() {
                            ""
                        } else {
                            strings::supported_tag(tag)?
                        }
                        .to_owned(),
                        false,
                    ))
                },
            ),
            bandwidth_kib: read_field(
                &mut root,
                "bandwidth_kib",
                "bandwidth_kib",
                defaults.bandwidth_kib,
                warnings,
                integer(0, 1_000_000),
            ),
            connections: read_field(
                &mut root,
                "connections",
                "connections",
                defaults.connections,
                warnings,
                integer(1, 16),
            ),
            on_play: read_field(
                &mut root,
                "on_play",
                "on_play",
                defaults.on_play,
                warnings,
                |v| match v.as_str()? {
                    "minimise" => Some((OnPlay::Minimise, false)),
                    "close" => Some((OnPlay::Close, false)),
                    _ => None,
                },
            ),
            download_tries: read_field(
                &mut download,
                "tries",
                "download.tries",
                defaults.download_tries,
                warnings,
                integer(1, 10),
            ),
            download_retry_s: read_field(
                &mut download,
                "retry_s",
                "download.retry_s",
                defaults.download_retry_s,
                warnings,
                |v| {
                    let value = v.as_float().or_else(|| v.as_integer().map(|n| n as f64))?;
                    if !value.is_finite() {
                        return None;
                    }
                    let clamped = value.clamp(0.5, 10.0);
                    Some((clamped, clamped != value))
                },
            ),
            limits: Limits {
                max_asset_size: read_limit(
                    &mut download,
                    "max_asset_bytes",
                    defaults.limits.max_asset_size,
                    warnings,
                ),
                max_manifest_size: read_limit(
                    &mut download,
                    "max_manifest_bytes",
                    defaults.limits.max_manifest_size,
                    warnings,
                ),
                max_assets_per_package: read_limit(
                    &mut download,
                    "max_assets_per_package",
                    defaults.limits.max_assets_per_package,
                    warnings,
                ),
                max_packages_per_release: read_limit(
                    &mut download,
                    "max_packages_per_release",
                    defaults.limits.max_packages_per_release,
                    warnings,
                ),
            },
        };
        (settings, root, download)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RealmRecord {
    pub id: RealmId,
    pub label: String,
    pub source: Option<Url>,
    pub(crate) unknown: Table,
}

#[derive(Clone, Debug, Default)]
pub struct SettingsDocument {
    pub settings: Settings,
    pub(crate) realms: Vec<RealmRecord>,
    pub(crate) default_realms_added: Vec<Url>,
    unknown: Table,
    unknown_download: Table,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettingsWarning {
    pub key: String,
    pub kind: WarningKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WarningKind {
    Unknown,
    Invalid,
    Clamped,
}

impl WarningKind {
    pub fn string_id(self) -> &'static str {
        match self {
            Self::Unknown => "launcher.settings.unknown",
            Self::Invalid => "launcher.settings.invalid",
            Self::Clamped => "launcher.settings.clamped",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SettingsReset {
    #[error("launcher settings exceed 256 KiB")]
    TooLarge,
    #[error("launcher settings are not UTF-8")]
    Utf8,
    #[error("launcher settings are not valid TOML")]
    Toml,
    #[error("launcher settings require format = 1")]
    Format,
}

impl SettingsReset {
    pub fn string_id(self) -> &'static str {
        "launcher.settings.file_reset"
    }
}

#[derive(Clone, Debug, Default)]
pub struct SettingsRead {
    pub document: SettingsDocument,
    pub warnings: Vec<SettingsWarning>,
    pub reset: Option<SettingsReset>,
}

impl SettingsDocument {
    pub fn realms(&self) -> &[RealmRecord] {
        &self.realms
    }

    /// The built-in realm URLs already added once (LCH-002A).
    pub fn default_realms_added(&self) -> &[Url] {
        &self.default_realms_added
    }

    pub fn parse(bytes: &[u8]) -> Result<SettingsRead, SettingsReset> {
        if bytes.len() > MAX_SETTINGS_BYTES {
            return Err(SettingsReset::TooLarge);
        }
        let mut table: Table = toml::from_str(str::from_utf8(bytes).map_err(|_| SettingsReset::Utf8)?)
            .map_err(|_| SettingsReset::Toml)?;
        if table.remove("format").and_then(|v| v.as_integer()) != Some(1) {
            return Err(SettingsReset::Format);
        }
        let mut warnings = Vec::new();
        let realms = read_realms(table.remove("realm"), &mut warnings);
        let default_realms_added = read_default_realms(table.remove(DEFAULT_REALMS_ADDED), &mut warnings);
        let download = match table.remove("download") {
            Some(Value::Table(download)) => download,
            Some(_) => {
                warn(&mut warnings, "download", WarningKind::Invalid);
                Table::new()
            }
            None => Table::new(),
        };
        let (settings, unknown, unknown_download) = Settings::read(table, download, &mut warnings);
        warn_unknown(&unknown, "", &mut warnings);
        warn_unknown(&unknown_download, "download.", &mut warnings);
        Ok(SettingsRead {
            document: Self {
                settings,
                realms,
                default_realms_added,
                unknown,
                unknown_download,
            },
            warnings,
            reset: None,
        })
    }

    pub(crate) fn load(path: &Path) -> io::Result<SettingsRead> {
        let bytes = match read_bounded(path, MAX_SETTINGS_BYTES) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(SettingsRead::default()),
            Err(error) => return Err(error),
        };
        match Self::parse(&bytes) {
            Ok(read) => Ok(read),
            Err(reset) => {
                fs::rename(path, path.with_extension("toml.bad"))?;
                Ok(SettingsRead {
                    reset: Some(reset),
                    ..SettingsRead::default()
                })
            }
        }
    }

    pub(crate) fn write(&self, path: &Path) -> io::Result<()> {
        let (settings, download) = self.settings.tables();
        let mut table = self.unknown.clone();
        table.extend(settings);
        table.insert("format".into(), Value::from(1));
        let mut download_table = self.unknown_download.clone();
        download_table.extend(download);
        table.insert("download".into(), Value::Table(download_table));
        if !self.default_realms_added.is_empty() {
            let urls = self
                .default_realms_added
                .iter()
                .map(|url| Value::from(url.as_str()));
            table.insert(DEFAULT_REALMS_ADDED.into(), Value::Array(urls.collect()));
        }
        if !self.realms.is_empty() {
            let rows = self.realms.iter().map(|realm| {
                let mut row = realm.unknown.clone();
                row.insert("id".into(), Value::from(realm.id.as_str()));
                row.insert("label".into(), Value::from(realm.label.clone()));
                if let Some(source) = &realm.source {
                    row.insert("source".into(), Value::from(source.as_str()));
                }
                Value::Table(row)
            });
            table.insert("realm".into(), Value::Array(rows.collect()));
        }
        let bytes = toml::to_string(&table).map_err(io::Error::other)?;
        if bytes.len() > MAX_SETTINGS_BYTES {
            return Err(io::Error::other(SettingsReset::TooLarge));
        }
        atomic_write(path, bytes.as_bytes())
    }
}

fn read_realms(value: Option<Value>, warnings: &mut Vec<SettingsWarning>) -> Vec<RealmRecord> {
    let rows = match value {
        Some(Value::Array(rows)) => rows,
        Some(_) => {
            warn(warnings, "realm", WarningKind::Invalid);
            return Vec::new();
        }
        None => return Vec::new(),
    };
    let mut seen = HashSet::new();
    let mut realms = Vec::new();
    for (index, row) in rows.into_iter().enumerate() {
        let key = format!("realm[{index}]");
        let Value::Table(mut table) = row else {
            warn(warnings, &key, WarningKind::Invalid);
            continue;
        };
        let id_key = format!("{key}.id");
        let id = table
            .remove("id")
            .and_then(|v| v.as_str()?.parse::<RealmId>().ok());
        let Some(id) = id.filter(|id| seen.insert(id.clone())) else {
            warn(warnings, &id_key, WarningKind::Invalid);
            continue;
        };
        let label = read_field(
            &mut table,
            "label",
            &format!("{key}.label"),
            id.to_string(),
            warnings,
            |v| {
                v.as_str()
                    .filter(|label| !label.trim().is_empty())
                    .map(|label| (label.to_owned(), false))
            },
        );
        let source = read_field(
            &mut table,
            "source",
            &format!("{key}.source"),
            None,
            warnings,
            |v| https_url(v.as_str()?).ok().map(|url| (Some(url), false)),
        );
        warn_unknown(&table, &format!("{key}."), warnings);
        realms.push(RealmRecord {
            id,
            label,
            source,
            unknown: table,
        });
    }
    realms
}

/// A wrong type reads as none added; an entry that is not an HTTPS URL is
/// dropped. Either way the built-in realm is offered once more, which the
/// realm list's IDs keep from duplicating.
fn read_default_realms(value: Option<Value>, warnings: &mut Vec<SettingsWarning>) -> Vec<Url> {
    let rows = match value {
        Some(Value::Array(rows)) => rows,
        Some(_) => {
            warn(warnings, DEFAULT_REALMS_ADDED, WarningKind::Invalid);
            return Vec::new();
        }
        None => return Vec::new(),
    };
    let mut urls = Vec::new();
    for (index, row) in rows.into_iter().enumerate() {
        match row.as_str().and_then(|url| https_url(url).ok()) {
            Some(url) if !urls.contains(&url) => urls.push(url),
            Some(_) => {}
            None => warn(
                warnings,
                &format!("{DEFAULT_REALMS_ADDED}[{index}]"),
                WarningKind::Invalid,
            ),
        }
    }
    urls
}

fn read_field<T>(
    table: &mut Table,
    field: &str,
    key: &str,
    default: T,
    warnings: &mut Vec<SettingsWarning>,
    parse: impl FnOnce(Value) -> Option<(T, bool)>,
) -> T {
    let Some(value) = table.remove(field) else {
        return default;
    };
    match parse(value) {
        Some((value, clamped)) => {
            if clamped {
                warn(warnings, key, WarningKind::Clamped);
            }
            value
        }
        None => {
            warn(warnings, key, WarningKind::Invalid);
            default
        }
    }
}

fn integer(min: u32, max: u32) -> impl FnOnce(Value) -> Option<(u32, bool)> {
    move |value| {
        let value = value.as_integer()?;
        let clamped = value.clamp(i64::from(min), i64::from(max));
        Some((u32::try_from(clamped).ok()?, clamped != value))
    }
}

fn count_value(value: impl TryInto<i64>) -> Value {
    Value::from(value.try_into().unwrap_or(i64::MAX))
}

fn read_limit<T: TryFrom<i64>>(
    table: &mut Table,
    name: &str,
    default: T,
    warnings: &mut Vec<SettingsWarning>,
) -> T {
    read_field(
        table,
        name,
        &format!("download.{name}"),
        default,
        warnings,
        |value| Some((T::try_from(value.as_integer()?).ok()?, false)),
    )
}

fn warn_unknown(table: &Table, prefix: &str, warnings: &mut Vec<SettingsWarning>) {
    for key in table.keys() {
        warn(warnings, &format!("{prefix}{key}"), WarningKind::Unknown);
    }
}

fn warn(warnings: &mut Vec<SettingsWarning>, key: &str, kind: WarningKind) {
    warnings.push(SettingsWarning {
        key: key.to_owned(),
        kind,
    });
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn warning(key: &str, kind: WarningKind) -> SettingsWarning {
        SettingsWarning {
            key: key.to_owned(),
            kind,
        }
    }

    /// SET-032: reading is lenient. Unknown keys are kept and written back and reported once,
    /// a wrong type or an enum value the schema lacks reads as the default, and a number
    /// outside its range is clamped to the nearest bound, each with a warning.
    #[test]
    fn set_032_lenient_reading_keeps_unknown_keys_defaults_wrong_types_and_clamps_numbers() {
        let read = SettingsDocument::parse(
            br#"
format = 1
language = 7
bandwidth_kib = 2000000
connections = 0
on_play = "hide"
future_toggle = true

[download]
tries = 99
retry_s = 0.1
future_window = "wide"
"#,
        )
        .unwrap();
        assert!(read.reset.is_none());
        let defaults = Settings::default();
        let settings = &read.document.settings;
        // Wrong type and unknown enum value: the default.
        assert_eq!(settings.language, defaults.language);
        assert_eq!(settings.on_play, defaults.on_play);
        // Out of range: the nearest bound, above and below.
        assert_eq!(settings.bandwidth_kib, 1_000_000);
        assert_eq!(settings.connections, 1);
        assert_eq!(settings.download_tries, 10);
        assert_eq!(settings.download_retry_s, 0.5);
        let mut warnings = read.warnings.clone();
        warnings.sort_by(|left, right| left.key.cmp(&right.key));
        assert_eq!(
            warnings,
            [
                warning("bandwidth_kib", WarningKind::Clamped),
                warning("connections", WarningKind::Clamped),
                warning("download.future_window", WarningKind::Unknown),
                warning("download.retry_s", WarningKind::Clamped),
                warning("download.tries", WarningKind::Clamped),
                warning("future_toggle", WarningKind::Unknown),
                warning("language", WarningKind::Invalid),
                warning("on_play", WarningKind::Invalid),
            ]
        );

        // The unknown keys are written back unchanged beside the corrected values.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher.toml");
        read.document.write(&path).unwrap();
        let written: Table = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written.get("future_toggle"), Some(&Value::from(true)));
        assert_eq!(
            written
                .get("download")
                .and_then(|download| download.get("future_window")),
            Some(&Value::from("wide"))
        );
        assert_eq!(written.get("connections"), Some(&Value::from(1)));
        // Read again, the file is clean except for the keys it still does not know.
        let again = SettingsDocument::load(&path).unwrap();
        assert_eq!(again.document.settings, read.document.settings);
        assert_eq!(
            again.warnings,
            [
                warning("future_toggle", WarningKind::Unknown),
                warning("download.future_window", WarningKind::Unknown),
            ]
        );
    }

    /// SET-032: a file over 256 KiB, not UTF-8, not TOML or of another `format` is renamed to
    /// `<file>.bad`, replacing an older one, every value reads as its default, and the reset is
    /// reported once.
    #[test]
    fn set_032_an_unreadable_file_is_renamed_bad_and_every_value_reads_as_its_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher.toml");
        let bad = dir.path().join("launcher.toml.bad");
        let mut oversized = b"format = 1\n# ".to_vec();
        oversized.resize(MAX_SETTINGS_BYTES + 1, b'x');
        let cases: [(&[u8], SettingsReset); 5] = [
            (&oversized, SettingsReset::TooLarge),
            (b"format = 1\nlanguage = \"\xff\"\n", SettingsReset::Utf8),
            (b"format = 1\nconnections = = 4\n", SettingsReset::Toml),
            (b"format = 2\nconnections = 4\n", SettingsReset::Format),
            (b"connections = 4\n", SettingsReset::Format),
        ];
        for (bytes, reason) in cases {
            fs::write(&path, bytes).unwrap();
            let read = SettingsDocument::load(&path).unwrap();
            assert_eq!(read.reset, Some(reason));
            assert_eq!(reason.string_id(), "launcher.settings.file_reset");
            assert_eq!(read.document.settings, Settings::default());
            assert!(read.document.realms().is_empty());
            // The file moved aside, over the previous `.bad`.
            assert!(!path.exists());
            assert_eq!(fs::read(&bad).unwrap(), bytes);
            // The next read finds no file: defaults, and the reset is not reported again.
            let next = SettingsDocument::load(&path).unwrap();
            assert_eq!(next.reset, None);
            assert_eq!(next.document.settings, Settings::default());
        }
        // A file exactly at the limit is read.
        let mut largest = b"format = 1\nconnections = 4\n# ".to_vec();
        largest.resize(MAX_SETTINGS_BYTES, b'x');
        fs::write(&path, &largest).unwrap();
        let read = SettingsDocument::load(&path).unwrap();
        assert_eq!((read.reset, read.document.settings.connections), (None, 4));
    }

    /// LCH-002A, LCH-004: the built-in realm marker is an optional `format = 1` key. A file
    /// without it reads as nothing added; it is written back, read again, and an older
    /// launcher keeps it as an unknown key. A wrong type or a non-HTTPS entry reads leniently.
    #[test]
    fn lch_002a_default_realm_marker_is_optional_and_round_trips() {
        let older = SettingsDocument::parse(b"format = 1\nconnections = 4\n").unwrap();
        assert!(older.document.default_realms_added().is_empty());
        assert!(older.warnings.is_empty());

        let url = "https://content.crescentsiege.com/crescent.csrealm";
        let mut document = older.document;
        document.default_realms_added.push(https_url(url).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher.toml");
        document.write(&path).unwrap();
        let written: Table = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written.get("format"), Some(&Value::from(1)));
        assert_eq!(
            written.get(DEFAULT_REALMS_ADDED),
            Some(&Value::Array(vec![Value::from(url)]))
        );
        let again = SettingsDocument::load(&path).unwrap();
        assert!(again.warnings.is_empty());
        assert_eq!(
            again
                .document
                .default_realms_added()
                .iter()
                .map(Url::as_str)
                .collect::<Vec<_>>(),
            [url]
        );
        assert_eq!(again.document.settings.connections, 4);

        let lenient = SettingsDocument::parse(
            format!("format = 1\ndefault_realms_added = [\"{url}\", 7, \"http://insecure.test/x.csrealm\", \"{url}\"]\n")
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(lenient.document.default_realms_added().len(), 1);
        assert_eq!(
            lenient.warnings,
            [
                warning("default_realms_added[1]", WarningKind::Invalid),
                warning("default_realms_added[2]", WarningKind::Invalid),
            ]
        );
        let wrong_type = SettingsDocument::parse(b"format = 1\ndefault_realms_added = true\n").unwrap();
        assert!(wrong_type.document.default_realms_added().is_empty());
        assert_eq!(
            wrong_type.warnings,
            [warning("default_realms_added", WarningKind::Invalid)]
        );
    }
}
