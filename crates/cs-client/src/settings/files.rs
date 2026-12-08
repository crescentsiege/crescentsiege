//! Bounded, lenient TOML and atomic replacement of scoped files (SET-030 to SET-037).

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use cs_profile::settings_schema::{Schema, SettingType};
use serde::Serialize;
use toml::{Table, Value};

pub const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_CHARACTER_FILES: usize = 1024;

/// Raw values, including settings an older client cannot interpret.
#[derive(Clone, Debug, Default)]
pub struct SettingsFile(Table);

#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error("settings file exceeds 256 KiB")]
    TooLarge,
    #[error("settings file is not UTF-8")]
    Utf8(#[from] std::str::Utf8Error),
    #[error("invalid settings TOML: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("expected settings format = 1")]
    Format,
}

impl SettingsFile {
    /// Parses a whole file. Individual values are validated against the active schema separately.
    pub fn parse(bytes: &[u8]) -> Result<Self, ParseError> {
        if bytes.len() > MAX_FILE_BYTES {
            return Err(ParseError::TooLarge);
        }
        let mut table: Table = toml::from_str(std::str::from_utf8(bytes)?)?;
        if table.remove("format") != Some(Value::Integer(1)) {
            return Err(ParseError::Format);
        }
        Ok(Self(table))
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        let mut path = key.split('.').peekable();
        let mut table = &self.0;
        while let Some(part) = path.next() {
            let value = table.get(part)?;
            if path.peek().is_none() {
                return Some(value);
            }
            table = value.as_table()?;
        }
        None
    }

    pub(crate) fn set(&mut self, key: &str, value: Option<Value>) {
        fn replace(table: &mut Table, key: &str, value: Option<Value>) {
            if let Some((head, rest)) = key.split_once('.') {
                if value.is_some() && !table.get(head).is_some_and(Value::is_table) {
                    table.insert(head.into(), Value::Table(Table::new()));
                }
                if let Some(child) = table.get_mut(head).and_then(Value::as_table_mut) {
                    replace(child, rest, value);
                    if child.is_empty() {
                        table.remove(head);
                    }
                }
            } else if let Some(value) = value {
                table.insert(key.to_owned(), value);
            } else {
                table.remove(key);
            }
        }
        replace(&mut self.0, key, value);
    }

    pub(crate) fn unknown_keys(&self, schema: &Schema) -> Vec<String> {
        let mut unknown = Vec::new();
        visit_unknown(&self.0, &mut Vec::new(), schema, &mut |path, _| {
            unknown.push(render_path(path));
        });
        unknown
    }

    /// Serializes known keys in schema order followed by forward-compatible data.
    pub fn encode(&self, schema: &Schema) -> io::Result<String> {
        let mut output = String::from("format = 1\n");
        for key in schema.keys() {
            if let Some(value) = self.get(key) {
                append(&mut output, key, value)?;
            }
        }
        let mut result = Ok(());
        visit_unknown(&self.0, &mut Vec::new(), schema, &mut |path, value| {
            if result.is_ok() {
                result = append(&mut output, &render_path(path), value);
            }
        });
        result?;
        Ok(output)
    }
}

fn append(output: &mut String, key: &str, value: &Value) -> io::Result<()> {
    write!(output, "{key} = ").map_err(io::Error::other)?;
    value
        .serialize(toml::ser::ValueSerializer::new(output))
        .map_err(io::Error::other)?;
    output.push('\n');
    if output.len() > MAX_FILE_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, ParseError::TooLarge));
    }
    Ok(())
}

fn render_path(path: &[&str]) -> String {
    path.iter()
        .map(|part| {
            if !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            {
                (*part).to_owned()
            } else {
                let mut quoted = String::from("\"");
                for ch in part.chars() {
                    match ch {
                        '"' => quoted.push_str("\\\""),
                        '\\' => quoted.push_str("\\\\"),
                        '\u{0}'..='\u{1f}' | '\u{7f}' => {
                            let _ = write!(quoted, "\\u{:04x}", u32::from(ch));
                        }
                        _ => quoted.push(ch),
                    }
                }
                quoted.push('"');
                quoted
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn visit_unknown<'a>(
    table: &'a Table,
    path: &mut Vec<&'a str>,
    schema: &Schema,
    visit: &mut impl FnMut(&[&str], &Value),
) {
    for (part, value) in table {
        path.push(part);
        let key = render_path(path);
        if !schema.contains_key(&key) {
            let prefix = format!("{key}.");
            if let Some(child) = value.as_table().filter(|table| !table.is_empty())
                && schema
                    .range(prefix.clone()..)
                    .next()
                    .is_some_and(|(k, _)| k.starts_with(&prefix))
            {
                visit_unknown(child, path, schema, visit);
            } else {
                visit(path, value);
            }
        }
        path.pop();
    }
}

/// Read outcome includes whether the client should post `settings.file_reset`.
pub(crate) fn read(path: &Path) -> (SettingsFile, bool) {
    let mut bytes = Vec::new();
    match File::open(path).and_then(|file| file.take(MAX_FILE_BYTES as u64 + 1).read_to_end(&mut bytes)) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return (SettingsFile::default(), false),
        Err(error) => {
            tracing::warn!(file = %path.display(), %error, "could not read settings");
            return (SettingsFile::default(), false);
        }
    }
    match SettingsFile::parse(&bytes) {
        Ok(file) => (file, false),
        Err(error) => {
            tracing::warn!(file = %path.display(), %error, "resetting invalid settings file");
            let bad = path.with_extension("toml.bad");
            if let Err(error) = fs::rename(path, &bad) {
                tracing::warn!(file = %path.display(), %error, "could not quarantine settings");
            }
            (SettingsFile::default(), true)
        }
    }
}

pub(crate) fn write(
    path: &Path,
    file: &SettingsFile,
    schema: &Schema,
    staged: impl FnOnce(),
) -> io::Result<()> {
    let output = file.encode(schema)?;
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("settings file needs a parent"))?;
    fs::create_dir_all(dir)?;
    cs_platform::fs::atomic_write_with_staged_hook(path, output.as_bytes(), staged)
}

/// Applies SET-032 numeric rules. The bool reports a range clamp, not ordinary step rounding.
pub(crate) fn normalize(ty: &SettingType, value: &Value) -> Option<(Value, bool)> {
    if ty.accepts(value) {
        return Some((value.clone(), false));
    }
    match ty {
        SettingType::Int {
            min, max, or_zero, ..
        } => {
            let n = value.as_integer()?;
            let clamped = n.clamp(*min, *max);
            let nearest = if *or_zero && n.abs_diff(0) < n.abs_diff(clamped) {
                0
            } else {
                clamped
            };
            Some((Value::Integer(nearest), true))
        }
        SettingType::Float { min, max, step, .. } => {
            let n = value
                .as_float()
                .or_else(|| value.as_integer().map(|n| n as f64))?;
            if !n.is_finite() {
                return None;
            }
            let bounded = n.clamp(*min, *max);
            let ticks = ((bounded - min) / step).round();
            let snapped = (min + ticks * step).clamp(*min, *max);
            Some((Value::Float(snapped), bounded != n))
        }
        SettingType::Pair { min, max, .. } => {
            let [a, b] = value.as_array()?.as_slice() else {
                return None;
            };
            let clamp = |value: &Value| Some(Value::Integer(value.as_integer()?.clamp(*min, *max)));
            Some((Value::Array(vec![clamp(a)?, clamp(b)?]), true))
        }
        _ => None,
    }
}

pub(crate) fn character_filename(world: u16, id: u64) -> String {
    format!("{world}-{id}.toml")
}

pub(crate) fn character_ids(path: &Path) -> Option<(u16, u64)> {
    let name = path.file_name()?.to_str()?;
    let (world, id) = name.strip_suffix(".toml")?.split_once('-')?;
    let (world, id) = (world.parse().ok()?, id.parse().ok()?);
    (character_filename(world, id) == name).then_some((world, id))
}

pub(crate) fn prune_characters(dir: &Path, list: Option<(u16, &BTreeSet<u64>)>) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut retained = Vec::<(SystemTime, PathBuf)>::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let Some((world, id)) = character_ids(&path) else {
            continue;
        };
        if !entry.file_type()?.is_file() {
            continue;
        }
        if list.is_some_and(|(listed, ids)| world == listed && !ids.contains(&id)) {
            remove(&path)?;
        } else {
            retained.push((entry.metadata()?.modified()?, path));
        }
    }
    let excess = retained.len().saturating_sub(MAX_CHARACTER_FILES);
    if excess != 0 {
        retained.sort_unstable();
        for (_, path) in retained.iter().take(excess) {
            remove(path)?;
        }
    }
    Ok(())
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}
