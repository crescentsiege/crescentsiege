//! Value types of profile entries, profile values, and the checks that tie them together (ARCH-040).

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use cs_formats::table::ids;

/// Longest `max_len` a `string` entry may declare, in bytes.
pub const MAX_STRING_LEN: u32 = 65_536;
/// Largest `max_items` a `list` entry may declare.
pub const MAX_LIST_ITEMS: u32 = 65_535;

// FAM-130 allows an explicit list bound of 65,536 skill IDs.
const MAX_EXPLICIT_LIST_ITEMS: u32 = 65_536;
/// Most names an `enum` entry may declare.
pub const MAX_ENUM_VALUES: usize = 1024;
/// Longest duration text accepted, in bytes.
const MAX_DURATION_TEXT: usize = 48;

/// The type of a profile entry, with its range. Every type is bounded (ARCH-040).
#[derive(Debug, Clone, PartialEq)]
pub enum ValueType {
    /// `true` or `false`.
    Bool,
    /// A 64-bit signed integer in `min..=max`.
    Int {
        /// Inclusive lower bound.
        min: i64,
        /// Inclusive upper bound.
        max: i64,
    },
    /// A finite 64-bit float in `min..=max`. Profiles may write integers for floats.
    Float {
        /// Inclusive lower bound (finite).
        min: f64,
        /// Inclusive upper bound (finite).
        max: f64,
    },
    /// UTF-8 text of at most `max_len` bytes.
    String {
        /// Longest value, in bytes.
        max_len: u32,
    },
    /// One of a declared set of symbols or dot-separated names.
    Enum {
        /// The names, in declaration order.
        values: Vec<String>,
    },
    /// An asset ID (PKG-010 syntax).
    AssetId,
    /// A duration in `min..=max`, written as text with a unit: `"250ms"`, `"1.5s"`, `"2m"`, `"1h"`.
    Duration {
        /// Inclusive lower bound.
        min: Duration,
        /// Inclusive upper bound.
        max: Duration,
    },
    /// `min_items..=max_items` values of a declared item type.
    List {
        /// The item type.
        item: Box<ValueType>,
        /// Fewest items.
        min_items: u32,
        /// Most items.
        max_items: u32,
    },
    /// A STR-002 string ID.
    StringId,
    /// A name of 1 to `max_len` bytes using `[a-z0-9_]`.
    Symbol { max_len: u32 },
    /// A value that may be unset. In TOML, an empty string explicitly unsets it.
    Optional(Box<ValueType>),
    /// One of the listed value types, tried in declaration order.
    OneOf(Vec<ValueType>),
    /// A TOML table with arbitrary keys of a checked type and one value type.
    Map {
        key: Box<ValueType>,
        value: Box<ValueType>,
        max_items: u32,
    },
    /// A TOML table with declared required and optional fields.
    Record(Vec<RecordField>),
}

/// One field of a profile record.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordField {
    /// Field name in the TOML table.
    pub name: String,
    /// Type and range of the field.
    pub ty: ValueType,
    /// Whether the field can be omitted.
    pub optional: bool,
}

impl ValueType {
    /// An integer in `min..=max`.
    #[must_use]
    pub fn int(min: i64, max: i64) -> Self {
        ValueType::Int { min, max }
    }

    /// A float in `min..=max`.
    #[must_use]
    pub fn float(min: f64, max: f64) -> Self {
        ValueType::Float { min, max }
    }

    /// A string of at most `max_len` bytes.
    #[must_use]
    pub fn string(max_len: u32) -> Self {
        ValueType::String { max_len }
    }

    /// An enum over the given names.
    #[must_use]
    pub fn enumeration(values: &[&str]) -> Self {
        ValueType::Enum {
            values: values.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    /// An asset ID.
    #[must_use]
    pub fn asset_id() -> Self {
        ValueType::AssetId
    }

    /// A duration in `min..=max`.
    #[must_use]
    pub fn duration(min: Duration, max: Duration) -> Self {
        ValueType::Duration { min, max }
    }

    /// A list of `min_items..=max_items` items of `item`.
    #[must_use]
    pub fn list(item: ValueType, min_items: u32, max_items: u32) -> Self {
        ValueType::List {
            item: Box::new(item),
            min_items,
            max_items,
        }
    }

    /// Checks the type definition itself: ordered and finite bounds, enum names, list limits.
    ///
    /// # Errors
    /// A message saying what is wrong.
    pub fn check_definition(&self) -> Result<(), String> {
        match self {
            ValueType::Bool | ValueType::AssetId | ValueType::StringId => Ok(()),
            ValueType::Symbol { max_len } => ValueType::string(*max_len).check_definition(),
            ValueType::Optional(inner) => inner.check_definition(),
            ValueType::OneOf(types) => {
                if types.is_empty() {
                    return Err("a union requires at least one type".to_owned());
                }
                types.iter().try_for_each(ValueType::check_definition)
            }
            ValueType::Map {
                key,
                value,
                max_items,
            } => {
                key.check_definition()?;
                if !(1..=65_536).contains(max_items) {
                    return Err(format!("map size limit must be 1 to 65536, not {max_items}"));
                }
                value.check_definition()
            }
            ValueType::Int { min, max } => {
                if min > max {
                    return Err(format!("min {min} is greater than max {max}"));
                }
                Ok(())
            }
            ValueType::Float { min, max } => {
                if !min.is_finite() || !max.is_finite() {
                    return Err("float bounds must be finite".to_owned());
                }
                if min > max {
                    return Err(format!("min {min:?} is greater than max {max:?}"));
                }
                Ok(())
            }
            ValueType::String { max_len } => {
                if *max_len == 0 || *max_len > MAX_STRING_LEN {
                    return Err(format!("max_len must be 1 to {MAX_STRING_LEN}, not {max_len}"));
                }
                Ok(())
            }
            ValueType::Enum { values } => {
                if values.is_empty() || values.len() > MAX_ENUM_VALUES {
                    return Err(format!(
                        "an enum must declare 1 to {MAX_ENUM_VALUES} names, not {}",
                        values.len()
                    ));
                }
                let mut seen = std::collections::HashSet::new();
                for v in values {
                    if !(ids::is_valid_symbol(v) || v.contains('.') && ids::is_valid_string_id(v)) {
                        return Err(format!("invalid enum name `{v}`"));
                    }
                    if !seen.insert(v.as_str()) {
                        return Err(format!("enum name `{v}` declared twice"));
                    }
                }
                Ok(())
            }
            ValueType::Duration { min, max } => {
                if min > max {
                    return Err(format!(
                        "min {} is greater than max {}",
                        format_duration(*min),
                        format_duration(*max)
                    ));
                }
                if max.as_nanos() > u128::from(u64::MAX) {
                    return Err("max is longer than the longest duration (2^64 - 1 ns)".to_owned());
                }
                Ok(())
            }
            ValueType::List {
                item,
                min_items,
                max_items,
            } => {
                if *max_items == 0 || *max_items > MAX_EXPLICIT_LIST_ITEMS {
                    return Err(format!(
                        "max_items must be 1 to {MAX_EXPLICIT_LIST_ITEMS}, not {max_items}"
                    ));
                }
                if min_items > max_items {
                    return Err(format!(
                        "min_items {min_items} is greater than max_items {max_items}"
                    ));
                }
                item.check_definition()
            }
            ValueType::Record(fields) => {
                let mut seen = std::collections::HashSet::new();
                for field in fields {
                    if !crate::schema::is_valid_segment(&field.name) || !seen.insert(&field.name) {
                        return Err(format!("invalid or repeated record field `{}`", field.name));
                    }
                    field.ty.check_definition()?;
                }
                Ok(())
            }
        }
    }

    /// What a value of this type looks like, for "expected ..." messages.
    #[must_use]
    pub fn expected(&self) -> String {
        match self {
            ValueType::Bool => "a boolean".to_owned(),
            ValueType::Int { .. } => "an integer".to_owned(),
            ValueType::Float { .. } => "a number".to_owned(),
            ValueType::String { .. } => "a string".to_owned(),
            ValueType::Enum { values } => format!("one of the strings {}", names(values)),
            ValueType::AssetId => "an asset ID string".to_owned(),
            ValueType::Duration { .. } => "a duration string such as \"250ms\" or \"1.5s\"".to_owned(),
            ValueType::List { item, .. } => format!("an array of {}", item.expected_plural()),
            ValueType::StringId => "a string ID".to_owned(),
            ValueType::Symbol { .. } => "a name using [a-z0-9_]".to_owned(),
            ValueType::Optional(inner) => inner.expected(),
            ValueType::OneOf(types) => types
                .iter()
                .map(ValueType::expected)
                .collect::<Vec<_>>()
                .join(" or "),
            ValueType::Record(_) | ValueType::Map { .. } => "a table".to_owned(),
        }
    }

    fn expected_plural(&self) -> String {
        match self {
            ValueType::Bool => "booleans".to_owned(),
            ValueType::Int { .. } => "integers".to_owned(),
            ValueType::Float { .. } => "numbers".to_owned(),
            ValueType::String { .. } => "strings".to_owned(),
            ValueType::Enum { values } => format!("strings from {}", names(values)),
            ValueType::AssetId => "asset ID strings".to_owned(),
            ValueType::Duration { .. } => "duration strings".to_owned(),
            ValueType::List { .. } => "arrays".to_owned(),
            ValueType::StringId => "string IDs".to_owned(),
            ValueType::Symbol { .. } => "names using [a-z0-9_]".to_owned(),
            ValueType::Optional(inner) => inner.expected_plural(),
            ValueType::OneOf(types) => types
                .iter()
                .map(ValueType::expected_plural)
                .collect::<Vec<_>>()
                .join(" or "),
            ValueType::Record(_) | ValueType::Map { .. } => "tables".to_owned(),
        }
    }

    /// Converts a TOML value of a profile file to a checked value of this type.
    ///
    /// # Errors
    /// Wrong type, out of range, too long, unknown name and so on.
    pub fn from_toml(&self, value: &toml::Value) -> Result<ProfileValue, ValueProblem> {
        match (self, value) {
            (ValueType::Optional(inner), value) if value.as_str() != Some("") => inner.from_toml(value),
            (ValueType::OneOf(types), value) => first_type(types, |ty| ty.from_toml(value)),
            (
                ValueType::Map {
                    key,
                    value,
                    max_items,
                },
                toml::Value::Table(table),
            ) => check_map(
                key,
                *max_items,
                table.iter().map(|(k, v)| (k.clone(), v)),
                |item| value.from_toml(item),
            ),
            (
                ValueType::List {
                    item,
                    min_items,
                    max_items,
                },
                toml::Value::Array(items),
            ) => check_list(items.iter(), *min_items, *max_items, |value| {
                item.from_toml(value)
            }),
            (ValueType::Record(fields), toml::Value::Table(table)) => check_record(
                fields,
                table.iter().map(|(name, value)| (name.as_str(), value)),
                ValueType::from_toml,
            ),
            (_, other) => {
                let raw = scalar_from_toml(other).ok_or_else(|| ValueProblem::WrongType {
                    expected: self.expected(),
                    found: toml_kind(other),
                })?;
                self.accept(raw)
            }
        }
    }

    /// Checks a value against this type and normalises it: integers become floats for `float` entries,
    /// strings become durations for `duration` entries.
    ///
    /// # Errors
    /// Wrong type, out of range, too long, unknown name and so on.
    pub fn accept(&self, value: ProfileValue) -> Result<ProfileValue, ValueProblem> {
        let wrong = |v: &ProfileValue| ValueProblem::WrongType {
            expected: self.expected(),
            found: v.kind_name(),
        };
        match (self, value) {
            (ValueType::Bool, v @ ProfileValue::Bool(_)) => Ok(v),
            (ValueType::Optional(_), ProfileValue::Unset) => Ok(ProfileValue::Unset),
            (ValueType::Optional(_), ProfileValue::Str(s)) if s.is_empty() => Ok(ProfileValue::Unset),
            (ValueType::Optional(inner), value) => inner.accept(value),
            (ValueType::OneOf(types), value) => first_type(types, |ty| ty.accept(value.clone())),
            (
                ValueType::Map {
                    key,
                    value,
                    max_items,
                },
                ProfileValue::Record(rows),
            ) => check_map(key, *max_items, rows.into_iter(), |item| value.accept(item)),
            (ValueType::StringId, ProfileValue::Str(s)) => {
                if ids::is_valid_string_id(&s) {
                    Ok(ProfileValue::Str(s))
                } else {
                    Err(ValueProblem::InvalidName(s))
                }
            }
            (ValueType::Symbol { max_len }, ProfileValue::Str(s)) => {
                if !s.is_empty()
                    && s.len() <= *max_len as usize
                    && s.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                {
                    Ok(ProfileValue::Str(s))
                } else {
                    Err(ValueProblem::InvalidName(s))
                }
            }
            (ValueType::Int { min, max }, ProfileValue::Int(i)) => {
                if i < *min || i > *max {
                    return Err(ValueProblem::OutOfRange {
                        value: i.to_string(),
                        range: format!("{min} to {max}"),
                    });
                }
                Ok(ProfileValue::Int(i))
            }
            (ValueType::Float { .. }, ProfileValue::Int(i)) => {
                #[allow(clippy::cast_precision_loss)]
                let f = i as f64;
                #[allow(clippy::cast_possible_truncation)]
                let exact = f.is_finite() && (f as i128) == i128::from(i);
                if !exact {
                    return Err(ValueProblem::Inexact(i.to_string()));
                }
                self.accept(ProfileValue::Float(f))
            }
            (ValueType::Float { min, max }, ProfileValue::Float(f)) => {
                if !f.is_finite() {
                    return Err(ValueProblem::NotFinite(format!("{f:?}")));
                }
                if f < *min || f > *max {
                    return Err(ValueProblem::OutOfRange {
                        value: format!("{f:?}"),
                        range: format!("{min:?} to {max:?}"),
                    });
                }
                // Normalise -0.0 so equal values print and compare equally.
                Ok(ProfileValue::Float(if f == 0.0 { 0.0 } else { f }))
            }
            (ValueType::String { max_len }, ProfileValue::Str(s)) => {
                if s.len() > *max_len as usize {
                    return Err(ValueProblem::TooLong {
                        len: s.len(),
                        max_len: *max_len,
                    });
                }
                Ok(ProfileValue::Str(s))
            }
            (ValueType::Enum { values }, ProfileValue::Str(s)) => {
                if values.contains(&s) {
                    Ok(ProfileValue::Str(s))
                } else {
                    Err(ValueProblem::UnknownName {
                        value: s,
                        allowed: names(values),
                    })
                }
            }
            (ValueType::AssetId, ProfileValue::Str(s)) => {
                if ids::is_valid_asset_id(&s) {
                    Ok(ProfileValue::Str(s))
                } else {
                    Err(ValueProblem::InvalidAssetId(s))
                }
            }
            (ValueType::Duration { .. }, ProfileValue::Str(s)) => {
                let d = parse_duration(&s).ok_or(ValueProblem::InvalidDuration(s))?;
                self.accept(ProfileValue::Duration(d))
            }
            (ValueType::Duration { min, max }, ProfileValue::Duration(d)) => {
                if d < *min || d > *max {
                    return Err(ValueProblem::OutOfRange {
                        value: format_duration(d),
                        range: format!("{} to {}", format_duration(*min), format_duration(*max)),
                    });
                }
                Ok(ProfileValue::Duration(d))
            }
            (
                ValueType::List {
                    item,
                    min_items,
                    max_items,
                },
                ProfileValue::List(items),
            ) => check_list(items.into_iter(), *min_items, *max_items, |value| {
                item.accept(value)
            }),
            (ValueType::Record(fields), ProfileValue::Record(record)) => {
                check_record(fields, record, ValueType::accept)
            }
            (_, v) => Err(wrong(&v)),
        }
    }
}

fn first_type(
    types: &[ValueType],
    check: impl Fn(&ValueType) -> Result<ProfileValue, ValueProblem>,
) -> Result<ProfileValue, ValueProblem> {
    let mut errors = Vec::new();
    for ty in types {
        match check(ty) {
            Ok(value) => return Ok(value),
            Err(error) => errors.push(error.to_string()),
        }
    }
    Err(ValueProblem::NoMatchingType(errors.join(" or ")))
}

fn check_map<T>(
    key: &ValueType,
    max: u32,
    entries: impl ExactSizeIterator<Item = (String, T)>,
    check: impl Fn(T) -> Result<ProfileValue, ValueProblem>,
) -> Result<ProfileValue, ValueProblem> {
    if entries.len() > max as usize {
        return Err(ValueProblem::ItemCount {
            found: entries.len(),
            min: 0,
            max,
        });
    }
    entries
        .map(|(name, value)| {
            let wrap = |problem| ValueProblem::Field {
                name: name.clone(),
                problem: Box::new(problem),
            };
            key.accept(name.clone().into()).map_err(wrap)?;
            let value = check(value).map_err(wrap)?;
            Ok((name, value))
        })
        .collect::<Result<_, _>>()
        .map(ProfileValue::Record)
}

fn check_list<T>(
    items: impl ExactSizeIterator<Item = T>,
    min: u32,
    max: u32,
    check: impl Fn(T) -> Result<ProfileValue, ValueProblem>,
) -> Result<ProfileValue, ValueProblem> {
    if !(min as usize..=max as usize).contains(&items.len()) {
        return Err(ValueProblem::ItemCount {
            found: items.len(),
            min,
            max,
        });
    }
    items
        .enumerate()
        .map(|(index, value)| {
            check(value).map_err(|problem| ValueProblem::Item {
                index,
                problem: Box::new(problem),
            })
        })
        .collect::<Result<_, _>>()
        .map(ProfileValue::List)
}

fn check_record<T>(
    fields: &[RecordField],
    values: impl IntoIterator<Item = (impl AsRef<str>, T)>,
    check: impl Fn(&ValueType, T) -> Result<ProfileValue, ValueProblem>,
) -> Result<ProfileValue, ValueProblem> {
    let mut record = BTreeMap::new();
    for (name, value) in values {
        let name = name.as_ref();
        let field = fields
            .iter()
            .find(|field| field.name == name)
            .ok_or_else(|| ValueProblem::UnknownField(name.to_owned()))?;
        let value = check(&field.ty, value).map_err(|problem| ValueProblem::Field {
            name: name.to_owned(),
            problem: Box::new(problem),
        })?;
        record.insert(name.to_owned(), value);
    }
    for field in fields {
        if !field.optional && !record.contains_key(&field.name) {
            return Err(ValueProblem::MissingField(field.name.clone()));
        }
    }
    Ok(ProfileValue::Record(record))
}

fn names(values: &[String]) -> String {
    let quoted: Vec<String> = values.iter().map(|v| format!("\"{v}\"")).collect();
    quoted.join(", ")
}

fn scalar_from_toml(value: &toml::Value) -> Option<ProfileValue> {
    Some(match value {
        toml::Value::Boolean(b) => ProfileValue::Bool(*b),
        toml::Value::Integer(i) => ProfileValue::Int(*i),
        toml::Value::Float(f) => ProfileValue::Float(*f),
        toml::Value::String(s) => ProfileValue::Str(s.clone()),
        toml::Value::Array(_) | toml::Value::Table(_) | toml::Value::Datetime(_) => return None,
    })
}

/// The kind of a TOML value, for "found ..." messages.
pub(crate) fn toml_kind(value: &toml::Value) -> &'static str {
    match value {
        toml::Value::Boolean(_) => "a boolean",
        toml::Value::Integer(_) => "an integer",
        toml::Value::Float(_) => "a float",
        toml::Value::String(_) => "a string",
        toml::Value::Array(_) => "an array",
        toml::Value::Table(_) => "a table",
        toml::Value::Datetime(_) => "a date-time",
    }
}

impl fmt::Display for ValueType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ValueType::Bool => f.write_str("bool"),
            ValueType::Int { min, max } => write!(f, "int {min}..={max}"),
            ValueType::Float { min, max } => write!(f, "float {min:?}..={max:?}"),
            ValueType::String { max_len } => write!(f, "string (at most {max_len} bytes)"),
            ValueType::Enum { values } => write!(f, "enum {{{}}}", values.join(", ")),
            ValueType::AssetId => f.write_str("asset ID"),
            ValueType::Duration { min, max } => {
                write!(
                    f,
                    "duration {}..={}",
                    format_duration(*min),
                    format_duration(*max)
                )
            }
            ValueType::List {
                item,
                min_items,
                max_items,
            } => write!(f, "list<{item}> ({min_items} to {max_items} items)"),
            ValueType::StringId => f.write_str("string ID"),
            ValueType::Symbol { max_len } => write!(f, "symbol (1 to {max_len} bytes)"),
            ValueType::Optional(inner) => write!(f, "optional {inner}"),
            ValueType::OneOf(types) => {
                for (index, ty) in types.iter().enumerate() {
                    if index > 0 {
                        f.write_str(" or ")?;
                    }
                    write!(f, "{ty}")?;
                }
                Ok(())
            }
            ValueType::Map {
                key,
                value,
                max_items,
            } => write!(f, "map<{key}, {value}> (at most {max_items} entries)"),
            ValueType::Record(fields) => {
                write!(f, "{{")?;
                for (index, field) in fields.iter().enumerate() {
                    if index > 0 {
                        write!(f, ", ")?;
                    }
                    let optional = if field.optional { "?" } else { "" };
                    write!(f, "{}{optional}: {}", field.name, field.ty)?;
                }
                write!(f, "}}")
            }
        }
    }
}

/// A resolved profile value. `enum`, `string` and asset-ID entries hold [`ProfileValue::Str`].
#[derive(Debug, Clone, PartialEq)]
pub enum ProfileValue {
    /// An omitted optional value.
    Unset,
    /// A `bool` entry.
    Bool(bool),
    /// An `int` entry.
    Int(i64),
    /// A `float` entry.
    Float(f64),
    /// A `string`, `enum` or asset-ID entry.
    Str(String),
    /// A `duration` entry.
    Duration(Duration),
    /// A `list` entry.
    List(Vec<ProfileValue>),
    /// A record with optional fields omitted when absent.
    Record(BTreeMap<String, ProfileValue>),
}

impl ProfileValue {
    /// A short name of the value's kind, for messages.
    #[must_use]
    pub fn kind_name(&self) -> &'static str {
        match self {
            ProfileValue::Unset => "unset",
            ProfileValue::Bool(_) => "a boolean",
            ProfileValue::Int(_) => "an integer",
            ProfileValue::Float(_) => "a float",
            ProfileValue::Str(_) => "a string",
            ProfileValue::Duration(_) => "a duration",
            ProfileValue::List(_) => "a list",
            ProfileValue::Record(_) => "a table",
        }
    }
}

/// Formats the value in TOML syntax, as it would be written in a value file.
impl fmt::Display for ProfileValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProfileValue::Unset => f.write_str("\"\""),
            ProfileValue::Bool(b) => write!(f, "{b}"),
            ProfileValue::Int(i) => write!(f, "{i}"),
            ProfileValue::Float(x) if x.is_nan() => f.write_str("nan"),
            ProfileValue::Float(x) if x.is_infinite() => f.write_str(if *x > 0.0 { "inf" } else { "-inf" }),
            ProfileValue::Float(x) => write!(f, "{x:?}"),
            ProfileValue::Str(s) => write_toml_string(f, s),
            ProfileValue::Duration(d) => write!(f, "\"{}\"", format_duration(*d)),
            ProfileValue::List(items) => {
                f.write_str("[")?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{item}")?;
                }
                f.write_str("]")
            }
            ProfileValue::Record(fields) => {
                f.write_str("{")?;
                for (index, (name, value)) in fields.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    write_toml_string(f, name)?;
                    write!(f, " = {value}")?;
                }
                f.write_str("}")
            }
        }
    }
}

fn write_toml_string(f: &mut fmt::Formatter<'_>, s: &str) -> fmt::Result {
    use fmt::Write as _;
    f.write_char('"')?;
    for c in s.chars() {
        match c {
            '"' => f.write_str("\\\"")?,
            '\\' => f.write_str("\\\\")?,
            '\n' => f.write_str("\\n")?,
            '\t' => f.write_str("\\t")?,
            '\r' => f.write_str("\\r")?,
            c if c.is_control() => write!(f, "\\u{:04X}", u32::from(c))?,
            c => f.write_char(c)?,
        }
    }
    f.write_char('"')
}

macro_rules! from_int {
    ($($t:ty),*) => {$(
        impl From<$t> for ProfileValue {
            fn from(v: $t) -> Self {
                ProfileValue::Int(i64::from(v))
            }
        }
    )*};
}
from_int!(i8, i16, i32, i64, u8, u16, u32);

impl From<bool> for ProfileValue {
    fn from(v: bool) -> Self {
        ProfileValue::Bool(v)
    }
}

impl From<f64> for ProfileValue {
    fn from(v: f64) -> Self {
        ProfileValue::Float(v)
    }
}

impl From<f32> for ProfileValue {
    fn from(v: f32) -> Self {
        ProfileValue::Float(f64::from(v))
    }
}

impl From<&str> for ProfileValue {
    fn from(v: &str) -> Self {
        ProfileValue::Str(v.to_owned())
    }
}

impl From<String> for ProfileValue {
    fn from(v: String) -> Self {
        ProfileValue::Str(v)
    }
}

impl From<Duration> for ProfileValue {
    fn from(v: Duration) -> Self {
        ProfileValue::Duration(v)
    }
}

impl<T: Into<ProfileValue>> From<Vec<T>> for ProfileValue {
    fn from(v: Vec<T>) -> Self {
        ProfileValue::List(v.into_iter().map(Into::into).collect())
    }
}

/// Why a value does not fit its entry's type.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ValueProblem {
    /// The value has the wrong type.
    #[error("wrong type: expected {expected}, found {found}")]
    WrongType {
        /// What the entry takes.
        expected: String,
        /// What was given.
        found: &'static str,
    },
    /// A number or duration outside the entry's range.
    #[error("{value} is out of range: must be {range}")]
    OutOfRange {
        /// The value.
        value: String,
        /// The allowed range.
        range: String,
    },
    /// NaN or an infinity.
    #[error("{0} is not a finite number")]
    NotFinite(String),
    /// An integer given for a float entry that a float cannot hold exactly.
    #[error("{0} cannot be represented exactly as a float; write it as a float")]
    Inexact(String),
    /// A string longer than the entry allows.
    #[error("string is {len} bytes; at most {max_len} are allowed")]
    TooLong {
        /// Its length in bytes.
        len: usize,
        /// The limit.
        max_len: u32,
    },
    /// A name the enum does not declare.
    #[error("\"{value}\" is not one of {allowed}")]
    UnknownName {
        /// The name given.
        value: String,
        /// The declared names.
        allowed: String,
    },
    /// A string does not conform to the declared name syntax.
    #[error("invalid name {0:?}")]
    InvalidName(String),
    /// A union rejected the value for every branch.
    #[error("{0}")]
    NoMatchingType(String),
    /// Not an asset ID (PKG-010).
    #[error("\"{0}\" is not a valid asset ID")]
    InvalidAssetId(String),
    /// Not a duration.
    #[error(
        "\"{0}\" is not a duration: write a number and a unit (ms, s, m or h), such as \"250ms\" or \"1.5s\""
    )]
    InvalidDuration(String),
    /// A list with too few or too many items.
    #[error("{found} items; must be {min} to {max}")]
    ItemCount {
        /// Items given.
        found: usize,
        /// Fewest allowed.
        min: u32,
        /// Most allowed.
        max: u32,
    },
    /// A problem with one item of a list.
    #[error("item {index}: {problem}")]
    Item {
        /// The 0-based item index.
        index: usize,
        /// What is wrong with it.
        problem: Box<ValueProblem>,
    },
    /// An unknown record field.
    #[error("unknown field `{0}`")]
    UnknownField(String),
    /// A required record field was omitted.
    #[error("missing required field `{0}`")]
    MissingField(String),
    /// A record field has a wrong type or value.
    #[error("field `{name}`: {problem}")]
    Field {
        /// Field name.
        name: String,
        /// What is wrong with it.
        problem: Box<ValueProblem>,
    },
}

const NANOS_PER_MS: u128 = 1_000_000;
const UNITS: [(&str, u128); 4] = [
    ("h", 3_600_000_000_000),
    ("m", 60_000_000_000),
    ("s", 1_000_000_000),
    ("ms", NANOS_PER_MS),
];

/// Parses a duration: a decimal number without sign or exponent followed by a unit, `ms`, `s`, `m`
/// (minutes) or `h`, such as `"250ms"`, `"1.5s"`, `"2m"`. The value must be a whole number of nanoseconds
/// and at most 2^64 - 1 ns.
#[must_use]
pub fn parse_duration(text: &str) -> Option<Duration> {
    if text.len() > MAX_DURATION_TEXT {
        return None;
    }
    let (number, unit) = if let Some(n) = text.strip_suffix("ms") {
        (n, NANOS_PER_MS)
    } else {
        let unit = UNITS
            .iter()
            .find(|(u, _)| u.len() == 1 && text.ends_with(u))
            .map(|(_, m)| *m)?;
        (text.get(..text.len() - 1)?, unit)
    };
    let (whole, frac) = match number.split_once('.') {
        Some((w, f)) => (w, f),
        None => (number, ""),
    };
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(frac) || (number.contains('.') && frac.is_empty()) {
        return None;
    }
    if whole.len() > 20 || frac.len() > 18 {
        return None;
    }
    let whole: u128 = whole.parse().ok()?;
    let mut nanos = whole.checked_mul(unit)?;
    if !frac.is_empty() {
        let scale = 10u128.checked_pow(u32::try_from(frac.len()).ok()?)?;
        let f: u128 = frac.parse().ok()?;
        let scaled = f.checked_mul(unit)?;
        if !scaled.is_multiple_of(scale) {
            return None;
        }
        nanos = nanos.checked_add(scaled / scale)?;
    }
    let nanos = u64::try_from(nanos).ok()?;
    Some(Duration::from_nanos(nanos))
}

/// Formats a duration in the canonical form [`parse_duration`] reads back: the largest unit that gives a
/// whole number, otherwise milliseconds with a fraction.
#[must_use]
pub fn format_duration(d: Duration) -> String {
    let nanos = d.as_nanos();
    if nanos == 0 {
        return "0s".to_owned();
    }
    for (unit, mult) in UNITS {
        if nanos.is_multiple_of(mult) {
            return format!("{}{unit}", nanos / mult);
        }
    }
    let frac = format!("{:06}", nanos % NANOS_PER_MS);
    format!("{}.{}ms", nanos / NANOS_PER_MS, frac.trim_end_matches('0'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        let ms = Duration::from_millis;
        assert_eq!(parse_duration("250ms"), Some(ms(250)));
        assert_eq!(parse_duration("1.5s"), Some(ms(1500)));
        assert_eq!(parse_duration("2m"), Some(ms(120_000)));
        assert_eq!(parse_duration("1h"), Some(ms(3_600_000)));
        assert_eq!(parse_duration("0s"), Some(ms(0)));
        assert_eq!(parse_duration("0.000001ms"), Some(Duration::from_nanos(1)));
        for bad in [
            "",
            "s",
            "ms",
            "1",
            "1.s",
            ".5s",
            "-1s",
            "+1s",
            "1 s",
            "1e3ms",
            "1us",
            "1.0000000001s",
            "1d",
            "1sec",
            "99999999999999999999999h",
        ] {
            assert_eq!(parse_duration(bad), None, "{bad}");
        }
        for d in [
            ms(0),
            ms(1),
            ms(999),
            ms(1000),
            ms(60_000),
            ms(90_000),
            Duration::from_nanos(1_500_001),
        ] {
            assert_eq!(parse_duration(&format_duration(d)), Some(d), "{d:?}");
        }
        assert_eq!(format_duration(ms(90_000)), "90s");
        assert_eq!(format_duration(Duration::from_micros(1500)), "1.5ms");
    }

    #[test]
    fn definitions() {
        assert!(ValueType::int(1, 0).check_definition().is_err());
        assert!(ValueType::float(f64::NAN, 1.0).check_definition().is_err());
        assert!(ValueType::string(0).check_definition().is_err());
        assert!(ValueType::enumeration(&[]).check_definition().is_err());
        assert!(ValueType::enumeration(&["a", "a"]).check_definition().is_err());
        assert!(ValueType::enumeration(&["A"]).check_definition().is_err());
        assert!(ValueType::list(ValueType::Bool, 2, 1).check_definition().is_err());
        assert!(
            ValueType::duration(Duration::from_secs(2), Duration::from_secs(1))
                .check_definition()
                .is_err()
        );
    }

    #[test]
    fn display_round_trips_through_toml() {
        let ty = ValueType::list(ValueType::string(64), 0, 4);
        let v = ProfileValue::from(vec!["a\"b\\c\nd\u{1}", "é"]);
        let doc = format!("x = {v}");
        let t: toml::Table = toml::from_str(&doc).unwrap();
        assert_eq!(ty.from_toml(&t["x"]).unwrap(), v);
    }
}
