//! Configuration value types and parsing rules shared by all layers.

use std::fmt;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::fs::validate_utf8_path;

/// The type and constraints of a registered key. Numeric and duration ranges
/// include both endpoints.
#[derive(Clone, Debug)]
pub enum Kind {
    Bool,
    Integer(RangeInclusive<i64>),
    Float(RangeInclusive<f64>),
    String,
    Path,
    Duration(RangeInclusive<Duration>),
    Enum(&'static [&'static str]),
    Strings,
    Table,
    Secret,
    /// An empty string leaves the secret unset. Otherwise use a secret reference.
    OptionalSecret,
}

impl Kind {
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Integer(_) => "integer",
            Self::Float(_) => "float",
            Self::String => "string",
            Self::Path => "path",
            Self::Duration(_) => "duration",
            Self::Enum(_) => "enum",
            Self::Strings => "list of strings",
            Self::Table => "table",
            Self::Secret => "secret reference",
            Self::OptionalSecret => "optional secret reference",
        }
    }

    pub(super) fn constraint(&self) -> String {
        match self {
            Self::Integer(range) => format!("{range:?}"),
            Self::Float(range) => format!("{range:?}"),
            Self::Duration(range) => format!("{range:?}"),
            Self::Enum(allowed) => format!("{allowed:?}"),
            _ => "any".into(),
        }
    }

    pub(super) fn parse_text(&self, text: &str) -> Option<ParsedValue> {
        let value = match self {
            Self::Bool => Value::Bool(text.parse().ok()?),
            Self::Integer(range) => Value::Integer(in_range(text.parse().ok()?, range)?),
            Self::Float(range) => {
                let value = in_range(text.parse::<f64>().ok()?, range)?;
                if !value.is_finite() {
                    return None;
                }
                Value::Float(value)
            }
            Self::String => Value::String(text.into()),
            Self::Path => {
                let path = Path::new(text);
                validate_utf8_path(path).ok()?;
                Value::Path(path.to_owned())
            }
            Self::Duration(range) => Value::Duration(in_range(parse_duration(text)?, range)?),
            Self::Enum(allowed) => {
                let variant = allowed.iter().find(|variant| **variant == text)?;
                Value::Enum(variant)
            }
            Self::Strings => {
                let mut table: toml::Table = format!("value = {text}").parse().ok()?;
                if table.len() != 1 {
                    return None;
                }
                Value::Strings(parse_strings(&table.remove("value")?)?)
            }
            Self::Table => {
                let mut wrapper: toml::Table = format!("value = {text}").parse().ok()?;
                if wrapper.len() != 1 {
                    return None;
                }
                let toml::Value::Table(table) = wrapper.remove("value")? else {
                    return None;
                };
                Value::Table(table)
            }
            Self::OptionalSecret if text.is_empty() => Value::UnsetSecret,
            Self::Secret | Self::OptionalSecret => {
                return Some(ParsedValue::Reference {
                    reference: SecretReference::parse(text)?,
                    optional: matches!(self, Self::OptionalSecret),
                });
            }
        };
        Some(ParsedValue::Value(value))
    }

    pub(super) fn parse_toml(&self, value: &toml::Value) -> Option<ParsedValue> {
        let value = match self {
            Self::Bool => Value::Bool(value.as_bool()?),
            Self::Integer(range) => Value::Integer(in_range(value.as_integer()?, range)?),
            Self::Float(range) => {
                let value = in_range(value.as_float()?, range)?;
                if !value.is_finite() {
                    return None;
                }
                Value::Float(value)
            }
            Self::Strings => Value::Strings(parse_strings(value)?),
            Self::Table => Value::Table(value.as_table()?.clone()),
            _ => return self.parse_text(value.as_str()?),
        };
        Some(ParsedValue::Value(value))
    }
}

fn in_range<T: Copy + PartialOrd>(value: T, range: &RangeInclusive<T>) -> Option<T> {
    range.contains(&value).then_some(value)
}

fn parse_duration(text: &str) -> Option<Duration> {
    let split = text.find(|c: char| !c.is_ascii_digit())?;
    let (count, unit) = text.split_at_checked(split)?;
    let count: u64 = count.parse().ok()?;
    match unit {
        "ns" => Some(Duration::from_nanos(count)),
        "us" | "µs" => Some(Duration::from_micros(count)),
        "ms" => Some(Duration::from_millis(count)),
        "s" => Some(Duration::from_secs(count)),
        "m" => Some(Duration::from_secs(count.checked_mul(60)?)),
        "h" => Some(Duration::from_secs(count.checked_mul(3_600)?)),
        "d" => Some(Duration::from_secs(count.checked_mul(86_400)?)),
        _ => None,
    }
}

fn parse_strings(value: &toml::Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

/// An effective, validated value.
#[derive(Debug)]
pub enum Value {
    Bool(bool),
    Integer(i64),
    Float(f64),
    String(String),
    Path(PathBuf),
    Duration(Duration),
    Enum(&'static str),
    Strings(Vec<String>),
    Table(toml::Table),
    Secret(Secret),
    UnsetSecret,
}

impl Value {
    pub(super) fn write_value(&self, out: &mut impl std::io::Write) -> std::io::Result<()> {
        // Debug escapes line breaks and control characters in text and paths.
        match self {
            Self::Bool(value) => write!(out, "{value}"),
            Self::Integer(value) => write!(out, "{value}"),
            Self::Float(value) => write!(out, "{value:?}"),
            Self::String(value) => write!(out, "{value:?}"),
            Self::Path(value) => write!(out, "{value:?}"),
            Self::Duration(value) => write!(out, "{value:?}"),
            Self::Enum(value) => write!(out, "{value:?}"),
            Self::Strings(value) => write!(out, "{value:?}"),
            Self::Table(value) => write!(out, "{}", toml::Value::Table(value.clone())),
            Self::Secret(secret) => write!(out, "{}", secret.reference),
            Self::UnsetSecret => out.write_all(b"<unset>"),
        }
    }
}

/// A secret payload. Reading the payload requires an explicit call.
pub struct Secret {
    reference: SecretReference,
    bytes: Vec<u8>,
}

impl Secret {
    pub(super) fn new(reference: SecretReference, bytes: Vec<u8>) -> Self {
        Self { reference, bytes }
    }

    pub fn expose_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// A validated layer value. Only the winning secret reference is resolved.
#[derive(Debug)]
pub(super) enum ParsedValue {
    Value(Value),
    Reference {
        reference: SecretReference,
        optional: bool,
    },
}

impl ParsedValue {
    pub(super) fn write_value(&self, out: &mut impl std::io::Write) -> std::io::Result<()> {
        match self {
            Self::Value(value) => value.write_value(out),
            Self::Reference { reference, .. } => write!(out, "{reference}"),
        }
    }
}

#[derive(Debug)]
pub(super) enum SecretReference {
    File(PathBuf),
    Environment(String),
}

impl SecretReference {
    fn parse(text: &str) -> Option<Self> {
        let (kind, target) = text.split_once(':')?;
        match kind {
            "file" => {
                let path = Path::new(target);
                validate_utf8_path(path).ok()?;
                Some(Self::File(path.to_owned()))
            }
            "env"
                if target.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    && target.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') =>
            {
                Some(Self::Environment(target.into()))
            }
            _ => None,
        }
    }
}

impl fmt::Display for SecretReference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(path) => write!(f, "secret file {path:?}"),
            Self::Environment(name) => write!(f, "secret environment {name}"),
        }
    }
}
