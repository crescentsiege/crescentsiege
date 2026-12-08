//! Rule values and their types (ARCH-051, ARCH-055): what the engine passes to a rule and what a rule returns.
//!
//! [`ValueType`] is plain data, so a rule registry outside this crate can describe signatures without
//! depending on Luau. [`Value`] is the Rust side of a value; the mapping to Luau values is ARCH-055's and is
//! implemented in `convert`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use crate::rng::Rng;
use crate::tables::{ScriptTable, TableSource};

/// The largest integer magnitude a rule value may have: 2^53. Luau numbers are doubles, so larger integers
/// would lose precision; ARCH-055 makes them an error in either direction when they are an input or a result
/// themselves, and leaves them out inside a row, view or record (Q-1626).
pub const MAX_SAFE_INTEGER: i64 = 1 << 53;

/// Whether a value has no rule value (ARCH-055, Q-1626): an integer beyond ±2^53, or a list holding one at
/// any depth of lists. Inside a row, view or record (and a map) such a column, field or entry is left out, so
/// rules read `nil` for it and the call goes on; as an input itself it fails the call. A record, map, view or
/// row inside it leaves out its own such fields instead.
#[must_use]
pub(crate) fn is_left_out(value: &Value) -> bool {
    match value {
        Value::Int(i) => !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(i),
        Value::List(items) => items.iter().any(is_left_out),
        _ => false,
    }
}

/// The length cap of [`ValueType::string`], in bytes. Use [`ValueType::string_max`] for another cap.
pub const DEFAULT_MAX_STRING_LEN: usize = 4096;

/// The item cap of [`ValueType::list`]. Use [`ValueType::list_max`] for another cap.
pub const DEFAULT_MAX_LIST_ITEMS: usize = 1024;

/// A named, typed slot: a rule input, a rule output, a record field or a view field.
pub type Field = (String, ValueType);

/// The type of a rule input or output (ARCH-055's value mapping).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ValueType {
    /// An integer in `min..=max`; both bounds lie within ±[`MAX_SAFE_INTEGER`]. A Luau number with no
    /// fractional part.
    Int {
        /// Inclusive lower bound.
        min: i64,
        /// Inclusive upper bound.
        max: i64,
    },
    /// A finite real in `min..=max`. A Luau number; NaN and infinities are invalid.
    Real {
        /// Inclusive lower bound.
        min: f64,
        /// Inclusive upper bound.
        max: f64,
    },
    /// A boolean.
    Bool,
    /// UTF-8 text of at most `max_len` bytes. A Luau string.
    String {
        /// Longest value in bytes.
        max_len: usize,
    },
    /// A string ID (STR-002). A Luau string.
    StringId,
    /// A canonical unsigned decimal string with inclusive decimal bounds.
    DecimalId { min: String, max: String },
    /// A finite number or UTF-8 text, used for named string format arguments.
    NumberOrString { max_len: usize },
    /// One of the given names. A Luau string holding the value's name.
    Enum(Vec<String>),
    /// The inner type, or absent (`nil`).
    Optional(Box<ValueType>),
    /// Alternatives tried in order.
    OneOf(Vec<ValueType>),
    /// Up to `max_items` values of one type. A Luau array from index 1.
    List {
        /// The item type.
        item: Box<ValueType>,
        /// Most items.
        max_items: usize,
    },
    /// Exactly `len` values of one type (a table `array` column, such as an RGBA8 colour). A Luau array from
    /// index 1. Its value is a [`Value::List`].
    Array {
        /// The item type.
        item: Box<ValueType>,
        /// The number of items.
        len: usize,
    },
    /// Up to `max_items` values of one type keyed by name. A Luau table of string → value. Its value is a
    /// [`Value::Map`].
    Map {
        /// The value type.
        value: Box<ValueType>,
        /// Most entries.
        max_items: usize,
    },
    /// A map with typed keys represented as strings and at most `max_items` entries.
    KeyedMap {
        key: Box<ValueType>,
        value: Box<ValueType>,
        max_items: usize,
    },
    /// A read-only view with named fields and typed extra entries, bounded in total.
    NamedMap {
        fields: Vec<Field>,
        value: Box<ValueType>,
        max_items: usize,
    },
    /// Named fields. A Luau table keyed by field name.
    Record(Vec<Field>),
    /// A row of the named table (TBL-040). Read-only; a Luau value indexed by column name.
    Row {
        /// The table the row belongs to.
        table: String,
    },
    /// An engine-provided read-only view with the given fields (ARCH-051). Indexed by field name like a
    /// record; writing to it is an error.
    View(Vec<Field>),
    /// An engine-provided read-only view with at least the given fields, checked like [`ValueType::View`]'s,
    /// and any others unchecked: a view whose fields include columns a profile adds (ITM-027, TBL-010).
    OpenView(Vec<Field>),
    /// A set of the given names. A Luau table of name → `true`.
    Flags(Vec<String>),
    /// The engine's random source (ARCH-053). Input only.
    Rng,
}

impl ValueType {
    /// An integer over the whole safe range.
    #[must_use]
    pub fn int() -> Self {
        ValueType::Int {
            min: -MAX_SAFE_INTEGER,
            max: MAX_SAFE_INTEGER,
        }
    }

    /// An integer in `min..=max`.
    #[must_use]
    pub fn int_range(min: i64, max: i64) -> Self {
        ValueType::Int { min, max }
    }

    /// Any finite real.
    #[must_use]
    pub fn real() -> Self {
        ValueType::Real {
            min: f64::MIN,
            max: f64::MAX,
        }
    }

    /// A real in `min..=max`.
    #[must_use]
    pub fn real_range(min: f64, max: f64) -> Self {
        ValueType::Real { min, max }
    }

    /// A string of at most [`DEFAULT_MAX_STRING_LEN`] bytes.
    #[must_use]
    pub fn string() -> Self {
        ValueType::String {
            max_len: DEFAULT_MAX_STRING_LEN,
        }
    }

    /// A string of at most `max_len` bytes.
    #[must_use]
    pub fn string_max(max_len: usize) -> Self {
        ValueType::String { max_len }
    }

    /// An enum over the given names.
    #[must_use]
    pub fn enumeration(names: &[&str]) -> Self {
        ValueType::Enum(names.iter().map(|s| (*s).to_owned()).collect())
    }

    /// Flags over the given names.
    #[must_use]
    pub fn flags(names: &[&str]) -> Self {
        ValueType::Flags(names.iter().map(|s| (*s).to_owned()).collect())
    }

    /// The type or `nil`.
    #[must_use]
    pub fn optional(inner: ValueType) -> Self {
        ValueType::Optional(Box::new(inner))
    }

    /// A list of at most [`DEFAULT_MAX_LIST_ITEMS`] items.
    #[must_use]
    pub fn list(item: ValueType) -> Self {
        ValueType::List {
            item: Box::new(item),
            max_items: DEFAULT_MAX_LIST_ITEMS,
        }
    }

    /// A list of at most `max_items` items.
    #[must_use]
    pub fn list_max(item: ValueType, max_items: usize) -> Self {
        ValueType::List {
            item: Box::new(item),
            max_items,
        }
    }

    /// A map of name → `value` with at most `max_items` entries.
    #[must_use]
    pub fn map(value: ValueType, max_items: usize) -> Self {
        ValueType::Map {
            value: Box::new(value),
            max_items,
        }
    }

    /// Exactly `len` items.
    #[must_use]
    pub fn array(item: ValueType, len: usize) -> Self {
        ValueType::Array {
            item: Box::new(item),
            len,
        }
    }

    /// A record with the given fields, in order.
    #[must_use]
    pub fn record(fields: &[(&str, ValueType)]) -> Self {
        ValueType::Record(fields.iter().map(|(n, t)| ((*n).to_owned(), t.clone())).collect())
    }

    /// A view with the given fields, in order.
    #[must_use]
    pub fn view(fields: &[(&str, ValueType)]) -> Self {
        ValueType::View(fields.iter().map(|(n, t)| ((*n).to_owned(), t.clone())).collect())
    }

    /// A row of the named table.
    #[must_use]
    pub fn row(table: &str) -> Self {
        ValueType::Row {
            table: table.to_owned(),
        }
    }

    /// A short description of the type, for messages.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            ValueType::Int { .. } => "integer".into(),
            ValueType::Real { .. } => "real".into(),
            ValueType::Bool => "boolean".into(),
            ValueType::String { .. } => "string".into(),
            ValueType::StringId => "string ID".into(),
            ValueType::DecimalId { min, max } => format!("decimal ID {min}..={max}"),
            ValueType::NumberOrString { .. } => "number or string".into(),
            ValueType::Enum(_) => "enum name".into(),
            ValueType::Optional(t) => format!("optional {}", t.describe()),
            ValueType::OneOf(variants) => format!("one of {}", describe_variants(variants)),
            ValueType::List { item, .. } => format!("list of {}", item.describe()),
            ValueType::Array { item, len } => format!("array of {len} {}", item.describe()),
            ValueType::Map { value, .. } => format!("map of {}", value.describe()),
            ValueType::KeyedMap { key, value, .. } => {
                format!("map from {} to {}", key.describe(), value.describe())
            }
            ValueType::NamedMap { value, .. } => format!("named map with {} extras", value.describe()),
            ValueType::Record(_) => "record".into(),
            ValueType::Row { table } => format!("row of table `{table}`"),
            ValueType::View(_) | ValueType::OpenView(_) => "view".into(),
            ValueType::Flags(_) => "flags".into(),
            ValueType::Rng => "random source".into(),
        }
    }

    /// Whether `nil` is a valid value of this type.
    #[must_use]
    pub fn accepts_nil(&self) -> bool {
        match self {
            ValueType::Optional(_) => true,
            ValueType::OneOf(variants) => variants.iter().any(ValueType::accepts_nil),
            _ => false,
        }
    }

    /// Checks that the type itself is well formed: bounds in order and within the safe range, names
    /// unique and non-empty. `output` refuses types a rule cannot return (the random source).
    pub(crate) fn validate(&self, output: bool) -> Result<(), String> {
        match self {
            ValueType::Int { min, max } => {
                if *min < -MAX_SAFE_INTEGER || *max > MAX_SAFE_INTEGER {
                    return Err(format!("integer bounds {min}..={max} exceed ±2^53"));
                }
                if min > max {
                    return Err(format!("integer bounds {min}..={max} are empty"));
                }
            }
            ValueType::Real { min, max } => {
                if min.is_nan() || max.is_nan() || min > max {
                    return Err(format!("real bounds {min}..={max} are invalid"));
                }
            }
            ValueType::Bool
            | ValueType::String { .. }
            | ValueType::StringId
            | ValueType::NumberOrString { .. }
            | ValueType::Row { .. } => {}
            ValueType::Enum(names) | ValueType::Flags(names) => unique_names(names, "name")?,
            ValueType::DecimalId { min, max } => check_decimal_id(min, min, max)
                .and_then(|()| check_decimal_id(max, min, max))
                .map_err(|e| format!("invalid decimal ID bounds: {e}"))?,
            ValueType::OneOf(variants) => {
                if variants.is_empty() {
                    return Err("one of requires at least one variant".into());
                }
                for variant in variants {
                    variant.validate(output)?;
                }
            }
            ValueType::Optional(inner) => {
                if matches!(**inner, ValueType::Optional(_)) {
                    return Err("optional of optional".into());
                }
                inner.validate(output)?;
            }
            ValueType::List { item, .. } | ValueType::Array { item, .. } => item.validate(output)?,
            ValueType::Map { value, .. } => value.validate(output)?,
            ValueType::KeyedMap { key, value, .. } => {
                key.validate_key_type()?;
                value.validate(output)?;
            }
            ValueType::NamedMap {
                fields,
                value,
                max_items,
            } => {
                validate_fields(fields, output)?;
                check_entry_count(
                    fields.iter().filter(|(_, ty)| !ty.accepts_nil()).count(),
                    *max_items,
                )?;
                value.validate(output)?;
            }
            ValueType::Record(fields) | ValueType::View(fields) | ValueType::OpenView(fields) => {
                validate_fields(fields, output)?;
            }
            ValueType::Rng => {
                if output {
                    return Err("the random source cannot be an output".into());
                }
            }
        }
        Ok(())
    }

    fn validate_key_type(&self) -> Result<(), String> {
        match self {
            Self::OneOf(variants) if !variants.is_empty() => {
                variants.iter().try_for_each(Self::validate_key_type)
            }
            Self::Optional(inner) => inner.validate_key_type(),
            Self::Int { .. }
            | Self::Real { .. }
            | Self::Bool
            | Self::String { .. }
            | Self::StringId
            | Self::DecimalId { .. }
            | Self::NumberOrString { .. }
            | Self::Enum(_) => self.validate(false),
            _ => Err(format!("{} has no string key representation", self.describe())),
        }
    }
}

fn describe_variants(variants: &[ValueType]) -> String {
    variants
        .iter()
        .map(|ty| match ty {
            ValueType::Int { min, max } => format!("integer {min}..={max}"),
            ValueType::Real { min, max } => format!("real {min:e}..={max:e}"),
            ValueType::Enum(names) => format!("enum {{{}}}", names.join(", ")),
            ValueType::Record(fields) => {
                let tags: Vec<_> = fields
                    .iter()
                    .filter_map(|(name, ty)| match ty {
                        ValueType::Enum(names) => Some(format!("{name}={}", names.join("|"))),
                        ValueType::Int { min, max } if min == max => Some(format!("{name}={min}")),
                        ValueType::Real { min, max } if min == max => Some(format!("{name}={min}")),
                        _ => None,
                    })
                    .collect();
                if tags.is_empty() {
                    let names: Vec<_> = fields.iter().map(|(name, _)| name.as_str()).collect();
                    format!("record {{{}}}", names.join(", "))
                } else {
                    format!("record {{{}}}", tags.join(", "))
                }
            }
            _ => ty.describe(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn first_variant<T>(
    variants: &[ValueType],
    mut try_variant: impl FnMut(&ValueType) -> Result<T, String>,
) -> Result<T, String> {
    for variant in variants {
        if let Ok(value) = try_variant(variant) {
            return Ok(value);
        }
    }
    Err(format!("expected one of: {}", describe_variants(variants)))
}

pub(crate) fn check_entry_count(count: usize, max_items: usize) -> Result<(), String> {
    if count > max_items {
        return Err(format!("{count} entries; at most {max_items} allowed"));
    }
    Ok(())
}

pub(crate) fn named_entry_type<'a>(fields: &'a [Field], value: &'a ValueType, key: &str) -> &'a ValueType {
    fields
        .iter()
        .find(|(name, _)| name == key)
        .map_or(value, |(_, ty)| ty)
}

pub(crate) fn check_map_key(ty: &ValueType, key: &str) -> Result<(), String> {
    match ty {
        ValueType::OneOf(variants) => first_variant(variants, |ty| check_map_key(ty, key)),
        ValueType::Optional(inner) => check_map_key(inner, key),
        ValueType::Int { min, max } => {
            let i = key
                .parse::<i64>()
                .ok()
                .filter(|i| i.to_string() == key)
                .ok_or_else(|| "expected a canonical decimal integer".to_owned())?;
            check_int(i, *min, *max)
        }
        ValueType::Real { min, max } => {
            let number = key.parse::<f64>().map_err(|_| "expected a number".to_owned())?;
            check_real(number, *min, *max)
        }
        ValueType::Bool if matches!(key, "true" | "false") => Ok(()),
        ValueType::String { max_len } | ValueType::NumberOrString { max_len } => check_len(key, *max_len),
        ValueType::StringId => check_string_id(key),
        ValueType::DecimalId { min, max } => check_decimal_id(key, min, max),
        ValueType::Enum(names) => check_enum(names, key),
        _ => Err(format!("expected key of type {}", ty.describe())),
    }
}

/// Checks a list of fields: unique, valid names and valid types.
pub(crate) fn validate_fields(fields: &[Field], output: bool) -> Result<(), String> {
    let names: Vec<String> = fields.iter().map(|(n, _)| n.clone()).collect();
    unique_names(&names, "field")?;
    for (name, ty) in fields {
        ty.validate(output).map_err(|e| format!("`{name}`: {e}"))?;
    }
    Ok(())
}

fn unique_names(names: &[String], what: &str) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for n in names {
        if n.is_empty() {
            return Err(format!("empty {what}"));
        }
        if !seen.insert(n.as_str()) {
            return Err(format!("{what} `{n}` is declared twice"));
        }
    }
    Ok(())
}

/// A rule value (ARCH-055).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Value {
    /// An absent optional value or a null (`nil`).
    Nil,
    /// A boolean.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A real.
    Real(f64),
    /// A string or a string ID.
    Str(String),
    /// An enum value, by name.
    Enum(String),
    /// A list.
    List(Vec<Value>),
    /// A record, by field name.
    Record(BTreeMap<String, Value>),
    /// A map, by key.
    Map(BTreeMap<String, Value>),
    /// A sparse map whose keys are Luau integers.
    IntMap(BTreeMap<i64, Value>),
    /// A set of flag names.
    Flags(BTreeSet<String>),
    /// A row of a table.
    Row(RowValue),
    /// A read-only view.
    View(View),
    /// The random source.
    Rng(Rng),
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Nil, Value::Nil) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Real(a), Value::Real(b)) => a == b,
            (Value::Str(a), Value::Str(b)) | (Value::Enum(a), Value::Enum(b)) => a == b,
            (Value::List(a), Value::List(b)) => a == b,
            (Value::Record(a), Value::Record(b)) | (Value::Map(a), Value::Map(b)) => a == b,
            (Value::IntMap(a), Value::IntMap(b)) => a == b,
            (Value::Flags(a), Value::Flags(b)) => a == b,
            (Value::Row(a), Value::Row(b)) => a == b,
            (Value::View(a), Value::View(b)) => a == b,
            (Value::Rng(a), Value::Rng(b)) => a.same_source(b),
            _ => false,
        }
    }
}

impl Value {
    /// A string value.
    #[must_use]
    pub fn str(s: &str) -> Self {
        Value::Str(s.to_owned())
    }

    /// An enum value.
    #[must_use]
    pub fn enum_name(s: &str) -> Self {
        Value::Enum(s.to_owned())
    }

    /// A record from fields.
    #[must_use]
    pub fn record<K: Into<String>>(fields: impl IntoIterator<Item = (K, Value)>) -> Self {
        Value::Record(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    /// A map from entries.
    #[must_use]
    pub fn map<K: Into<String>>(entries: impl IntoIterator<Item = (K, Value)>) -> Self {
        Value::Map(entries.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    /// A sparse map from integer keys.
    #[must_use]
    pub fn int_map(entries: impl IntoIterator<Item = (i64, Value)>) -> Self {
        Value::IntMap(entries.into_iter().collect())
    }

    /// A flag set from names.
    #[must_use]
    pub fn flags(names: &[&str]) -> Self {
        Value::Flags(names.iter().map(|s| (*s).to_owned()).collect())
    }

    /// The value as an integer, if it is one.
    #[must_use]
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(v) => Some(*v),
            _ => None,
        }
    }

    /// The value as a real, if it is one (integers convert).
    #[must_use]
    pub fn as_real(&self) -> Option<f64> {
        match self {
            Value::Real(v) => Some(*v),
            #[allow(clippy::cast_precision_loss)] // Rule integers are within ±2^53.
            Value::Int(v) => Some(*v as f64),
            _ => None,
        }
    }

    /// The value as a boolean, if it is one.
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(v) => Some(*v),
            _ => None,
        }
    }

    /// The text of a string or enum value.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) | Value::Enum(s) => Some(s),
            _ => None,
        }
    }

    /// A field of a record or view, an entry of a map, or a column of a row.
    #[must_use]
    pub fn field(&self, name: &str) -> Option<Value> {
        match self {
            Value::Record(m) | Value::Map(m) => m.get(name).cloned(),
            Value::View(v) => v.get(name).cloned(),
            Value::Row(r) => r.get(name),
            _ => None,
        }
    }

    /// A short name of the value's kind, for messages.
    #[must_use]
    pub fn kind_name(&self) -> &'static str {
        match self {
            Value::Nil => "nil",
            Value::Bool(_) => "boolean",
            Value::Int(_) => "integer",
            Value::Real(_) => "real",
            Value::Str(_) => "string",
            Value::Enum(_) => "enum name",
            Value::List(_) => "list",
            Value::Record(_) => "record",
            Value::Map(_) | Value::IntMap(_) => "map",
            Value::Flags(_) => "flags",
            Value::Row(_) => "row",
            Value::View(_) => "view",
            Value::Rng(_) => "random source",
        }
    }
}

/// Checks a value against a type: the check the host applies to inputs the engine passes, and that
/// [`crate::ScriptHost`] callers can apply to anything else.
///
/// # Errors
/// What is wrong, naming the nested field or item where there is one.
pub fn check(ty: &ValueType, value: &Value) -> Result<(), String> {
    match (ty, value) {
        (ValueType::OneOf(variants), v) => first_variant(variants, |ty| check(ty, v)),
        (ValueType::Optional(_), Value::Nil) => Ok(()),
        (ValueType::Optional(inner), v) => check(inner, v),
        (ValueType::Int { min, max }, Value::Int(v)) => check_int(*v, *min, *max),
        (ValueType::Real { min, max }, Value::Real(v)) => check_real(*v, *min, *max),
        // An integer is a real too: within ±2^53 it is exact as a Luau number.
        (ValueType::Real { min, max }, Value::Int(v)) => {
            check_int(*v, -MAX_SAFE_INTEGER, MAX_SAFE_INTEGER)?;
            #[allow(clippy::cast_precision_loss)] // Within ±2^53.
            check_real(*v as f64, *min, *max)
        }
        (ValueType::Bool, Value::Bool(_)) => Ok(()),
        (ValueType::String { max_len }, Value::Str(s)) => check_len(s, *max_len),
        (ValueType::StringId, Value::Str(s)) => check_string_id(s),
        (ValueType::DecimalId { min, max }, Value::Str(s)) => check_decimal_id(s, min, max),
        (ValueType::NumberOrString { max_len }, Value::Str(s)) => check_len(s, *max_len),
        (ValueType::NumberOrString { .. }, Value::Int(n)) => {
            check_int(*n, -MAX_SAFE_INTEGER, MAX_SAFE_INTEGER)
        }
        (ValueType::NumberOrString { .. }, Value::Real(n)) => check_real(*n, f64::MIN, f64::MAX),
        (ValueType::Enum(names), Value::Enum(n)) => check_enum(names, n),
        (ValueType::List { item, max_items }, Value::List(items)) => {
            if items.len() > *max_items {
                return Err(format!("{} items; at most {max_items} allowed", items.len()));
            }
            for (i, v) in items.iter().enumerate() {
                check(item, v).map_err(|e| format!("[{}]: {e}", i + 1))?;
            }
            Ok(())
        }
        (ValueType::Array { item, len }, Value::List(items)) => {
            if items.len() != *len {
                return Err(format!("{} items; exactly {len} required", items.len()));
            }
            for (i, v) in items.iter().enumerate() {
                check(item, v).map_err(|e| format!("[{}]: {e}", i + 1))?;
            }
            Ok(())
        }
        (
            ValueType::Map { value, max_items } | ValueType::KeyedMap { value, max_items, .. },
            Value::Map(map),
        ) => {
            check_entry_count(map.len(), *max_items)?;
            for (k, v) in map.iter().filter(|(_, v)| !is_left_out(v)) {
                if let ValueType::KeyedMap { key, .. } = ty {
                    check_map_key(key, k).map_err(|e| format!("map key `{k}`: {e}"))?;
                }
                check(value, v).map_err(|e| format!("`{k}`: {e}"))?;
            }
            Ok(())
        }
        (
            ValueType::KeyedMap {
                key,
                value,
                max_items,
            },
            Value::IntMap(map),
        ) => {
            check_entry_count(map.len(), *max_items)?;
            for (&k, v) in map
                .iter()
                .filter(|&(&k, v)| !is_left_out(&Value::Int(k)) && !is_left_out(v))
            {
                check(key, &Value::Int(k)).map_err(|e| format!("map key `{k}`: {e}"))?;
                check(value, v).map_err(|e| format!("`{k}`: {e}"))?;
            }
            Ok(())
        }
        (ValueType::Record(fields), Value::Record(map)) => check_fields(fields, |n| map.get(n), map.keys()),
        (ValueType::View(fields), Value::View(view)) => check_fields(fields, |n| view.get(n), view.0.keys()),
        (ValueType::OpenView(fields), Value::View(view)) => {
            check_fields(fields, |n| view.get(n), std::iter::empty())
        }
        (
            ValueType::NamedMap {
                fields,
                value,
                max_items,
            },
            Value::View(view),
        ) => {
            check_entry_count(view.0.len(), *max_items)?;
            check_fields(fields, |n| view.get(n), std::iter::empty())?;
            for (k, v) in view.fields().filter(|(_, v)| !is_left_out(v)) {
                if !fields.iter().any(|(name, _)| name == k) {
                    check(value, v).map_err(|e| format!("`{k}`: {e}"))?;
                }
            }
            Ok(())
        }
        (ValueType::Flags(names), Value::Flags(set)) => {
            for n in set {
                if !names.contains(n) {
                    return Err(format!("unknown flag `{n}`"));
                }
            }
            Ok(())
        }
        (ValueType::Row { table }, Value::Row(row)) => {
            if row.table_name() == table {
                Ok(())
            } else {
                Err(format!(
                    "a row of table `{}`, expected table `{table}`",
                    row.table_name()
                ))
            }
        }
        (ValueType::Rng, Value::Rng(_)) => Ok(()),
        (ty, v) => Err(format!("expected {}, found {}", ty.describe(), v.kind_name())),
    }
}

fn check_fields<'a>(
    fields: &[Field],
    get: impl Fn(&str) -> Option<&'a Value>,
    keys: impl Iterator<Item = &'a String>,
) -> Result<(), String> {
    for (name, fty) in fields {
        match get(name) {
            // Left out: the rule reads `nil` and the call goes on, even for a field the type requires
            // (ARCH-055, Q-1626).
            Some(v) if is_left_out(v) => {}
            Some(v) => check(fty, v).map_err(|e| format!("`{name}`: {e}"))?,
            None if fty.accepts_nil() => {}
            None => return Err(format!("missing field `{name}`")),
        }
    }
    for k in keys {
        if !fields.iter().any(|(n, _)| n == k) && !get(k).is_some_and(is_left_out) {
            return Err(format!("unknown field `{k}`"));
        }
    }
    Ok(())
}

pub(crate) fn check_int(v: i64, min: i64, max: i64) -> Result<(), String> {
    if !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&v) {
        return Err(format!("integer {v} is beyond ±2^53"));
    }
    if v < min || v > max {
        return Err(format!("{v} is out of range {min}..={max}"));
    }
    Ok(())
}

pub(crate) fn check_decimal_id(s: &str, min: &str, max: &str) -> Result<(), String> {
    if s.is_empty() || (s.len() > 1 && s.starts_with('0')) || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err("expected a canonical unsigned decimal ID".into());
    }
    let compare = |bound: &str| s.len().cmp(&bound.len()).then_with(|| s.cmp(bound));
    if compare(min) == Ordering::Less || compare(max) == Ordering::Greater {
        return Err(format!("decimal ID is out of range {min}..={max}"));
    }
    Ok(())
}

pub(crate) fn check_real(v: f64, min: f64, max: f64) -> Result<(), String> {
    if !v.is_finite() {
        return Err(format!("{v} is not a finite number"));
    }
    if v < min || v > max {
        return Err(format!("{v} is out of range {min}..={max}"));
    }
    Ok(())
}

pub(crate) fn check_len(s: &str, max_len: usize) -> Result<(), String> {
    check_len_bytes(s.len(), max_len)
}

pub(crate) fn check_len_bytes(len: usize, max_len: usize) -> Result<(), String> {
    if len > max_len {
        return Err(format!("string of {len} bytes; at most {max_len} allowed"));
    }
    Ok(())
}

pub(crate) fn check_string_id(s: &str) -> Result<(), String> {
    if cs_formats::table::ids::is_valid_string_id(s) {
        Ok(())
    } else {
        Err(format!("`{s}` is not a valid string ID"))
    }
}

pub(crate) fn check_enum(names: &[String], n: &str) -> Result<(), String> {
    if names.iter().any(|x| x == n) {
        Ok(())
    } else {
        Err(format!("`{n}` is not one of {}", names.join(", ")))
    }
}

/// An engine-provided read-only view (ARCH-051): named fields a rule can read but not write. Cloning shares
/// the fields.
#[derive(Clone, PartialEq, Default)]
pub struct View(pub(crate) Arc<BTreeMap<String, Value>>);

impl View {
    /// A view of the given fields.
    #[must_use]
    pub fn new<K: Into<String>>(fields: impl IntoIterator<Item = (K, Value)>) -> Self {
        View(Arc::new(fields.into_iter().map(|(k, v)| (k.into(), v)).collect()))
    }

    /// One field.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name)
    }

    /// Every field, by name.
    pub fn fields(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// Whether two handles share the same fields (not just equal ones).
    #[must_use]
    pub fn same_view(&self, other: &View) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for View {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.0.iter()).finish()
    }
}

/// One row of a table, read lazily by column name (TBL-040). Rows are read-only.
#[derive(Clone)]
pub struct RowValue {
    pub(crate) table: Arc<dyn ScriptTable>,
    pub(crate) name: Arc<str>,
    pub(crate) index: usize,
}

impl RowValue {
    /// The row at `index` of a table, or `None` past the last row.
    #[must_use]
    pub fn new(name: &str, table: Arc<dyn ScriptTable>, index: usize) -> Option<Self> {
        (index < table.len()).then(|| RowValue {
            table,
            name: Arc::from(name),
            index,
        })
    }

    /// The row of the named table with the given whole key.
    #[must_use]
    pub fn lookup(source: &dyn TableSource, table: &str, key: &[Value]) -> Option<Self> {
        let t = source.table(table)?;
        let index = t.get(key)?;
        RowValue::new(table, t, index)
    }

    /// The name of the table.
    #[must_use]
    pub fn table_name(&self) -> &str {
        &self.name
    }

    /// The row's index in key order.
    #[must_use]
    pub fn index(&self) -> usize {
        self.index
    }

    /// A column's value; `None` for an unknown column or a value the script mapping cannot carry.
    #[must_use]
    pub fn get(&self, column: &str) -> Option<Value> {
        self.table.cell(self.index, column).ok().flatten()
    }

    /// Rows of the same table, for `find`.
    pub(crate) fn range(table: &Arc<dyn ScriptTable>, name: &Arc<str>, rows: Range<usize>) -> Vec<RowValue> {
        rows.map(|index| RowValue {
            table: Arc::clone(table),
            name: Arc::clone(name),
            index,
        })
        .collect()
    }
}

impl PartialEq for RowValue {
    fn eq(&self, other: &Self) -> bool {
        // Compare the data pointers only: the same table object, the same row.
        std::ptr::addr_eq(Arc::as_ptr(&self.table), Arc::as_ptr(&other.table)) && self.index == other.index
    }
}

impl fmt::Debug for RowValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Row({}#{})", self.name, self.index)
    }
}
