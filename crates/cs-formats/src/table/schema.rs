//! The schema model (TBL-001 to TBL-004): column types, attributes, key parts, and the schema hash
//! (TBL-012).

use std::collections::HashMap;
use std::fmt;

use super::check::normalize_cell;
use super::encoding;
use super::error::{SchemaError, ValueError};
use super::ids;
use super::value::{Cell, InputValue};

/// Most columns a table may have.
pub const MAX_COLUMNS: usize = 1024;
pub(crate) const MAX_UNIQUE_SETS: usize = MAX_COLUMNS;
pub(crate) const MAX_RECORD_FIELDS: usize = 32;
/// Default `max_len` of `string` columns, in bytes (TBL-002).
pub const DEFAULT_MAX_LEN: u32 = 255;
/// Largest `max_len` a `string` column may declare, in bytes.
pub const MAX_STRING_LEN: u32 = 16 * 1024 * 1024;
/// Default `max_items` of `list` columns (TBL-002).
pub const DEFAULT_MAX_ITEMS: u32 = 64;
/// Largest `array` length or `list` `max_items`.
pub const MAX_ITEMS: u32 = 65_535;
/// Most names an `enum` may declare (its index is stored as a `u16`).
pub const MAX_ENUM_VALUES: usize = 65_536;
/// Most names a `flags` column may declare (TBL-002).
pub const MAX_FLAGS: usize = 64;

/// An integer column type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntType {
    /// `i8`
    I8,
    /// `i16`
    I16,
    /// `i32`
    I32,
    /// `i64`
    I64,
    /// `u8`
    U8,
    /// `u16`
    U16,
    /// `u32`
    U32,
    /// `u64`
    U64,
}

impl IntType {
    /// The type's name in schema files.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            IntType::I8 => "i8",
            IntType::I16 => "i16",
            IntType::I32 => "i32",
            IntType::I64 => "i64",
            IntType::U8 => "u8",
            IntType::U16 => "u16",
            IntType::U32 => "u32",
            IntType::U64 => "u64",
        }
    }

    /// Stored width in bytes.
    #[must_use]
    pub fn width(self) -> usize {
        match self {
            IntType::I8 | IntType::U8 => 1,
            IntType::I16 | IntType::U16 => 2,
            IntType::I32 | IntType::U32 => 4,
            IntType::I64 | IntType::U64 => 8,
        }
    }

    /// Whether the type is signed.
    #[must_use]
    pub fn signed(self) -> bool {
        matches!(self, IntType::I8 | IntType::I16 | IntType::I32 | IntType::I64)
    }

    /// Smallest value of the type.
    #[must_use]
    pub fn min_value(self) -> i128 {
        match self {
            IntType::I8 => i128::from(i8::MIN),
            IntType::I16 => i128::from(i16::MIN),
            IntType::I32 => i128::from(i32::MIN),
            IntType::I64 => i128::from(i64::MIN),
            _ => 0,
        }
    }

    /// Largest value of the type.
    #[must_use]
    pub fn max_value(self) -> i128 {
        match self {
            IntType::I8 => i128::from(i8::MAX),
            IntType::I16 => i128::from(i16::MAX),
            IntType::I32 => i128::from(i32::MAX),
            IntType::I64 => i128::from(i64::MAX),
            IntType::U8 => i128::from(u8::MAX),
            IntType::U16 => i128::from(u16::MAX),
            IntType::U32 => i128::from(u32::MAX),
            IntType::U64 => i128::from(u64::MAX),
        }
    }

    pub(crate) const ALL: [IntType; 8] = [
        IntType::I8,
        IntType::I16,
        IntType::I32,
        IntType::I64,
        IntType::U8,
        IntType::U16,
        IntType::U32,
        IntType::U64,
    ];
}

/// A float column type. Only finite values are valid (TBL-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FloatType {
    /// `f32`
    F32,
    /// `f64`
    F64,
}

impl FloatType {
    /// The type's name in schema files.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            FloatType::F32 => "f32",
            FloatType::F64 => "f64",
        }
    }
}

/// The types a key column may have (TBL-004), and so the types a `ref` column stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyType {
    /// `u32`
    U32,
    /// `i32`
    I32,
    /// `u64`
    U64,
    /// `string`
    String,
}

impl KeyType {
    /// The type's name in schema files.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            KeyType::U32 => "u32",
            KeyType::I32 => "i32",
            KeyType::U64 => "u64",
            KeyType::String => "string",
        }
    }

    /// Parses a key type name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<KeyType> {
        match name {
            "u32" => Some(KeyType::U32),
            "i32" => Some(KeyType::I32),
            "u64" => Some(KeyType::U64),
            "string" => Some(KeyType::String),
            _ => None,
        }
    }
}

/// A scalar type with its attributes: the type of a scalar column, or the item type of an `array` or `list`.
#[derive(Debug, Clone, PartialEq)]
pub enum ScalarType {
    /// A record item (allowed only as a column or list item).
    Record(Vec<ColumnDef>),
    /// `bool`
    Bool,
    /// An integer type with optional inclusive bounds (TBL-003).
    Int {
        /// The integer type.
        ty: IntType,
        /// Inclusive lower bound.
        min: Option<i128>,
        /// Inclusive upper bound.
        max: Option<i128>,
    },
    /// A float type with optional inclusive bounds (TBL-003).
    Float {
        /// The float type.
        ty: FloatType,
        /// Inclusive lower bound.
        min: Option<f64>,
        /// Inclusive upper bound.
        max: Option<f64>,
    },
    /// UTF-8 text of at most `max_len` bytes.
    String {
        /// Longest value in bytes (default [`DEFAULT_MAX_LEN`]).
        max_len: u32,
    },
    /// A string ID (STR-002).
    Text,
    /// An asset ID (PKG-010), optionally restricted to kinds.
    Asset {
        /// Allowed kinds (PKG-050), sorted and unique; empty allows every kind.
        kinds: Vec<String>,
    },
    /// A key of another table.
    Ref {
        /// The target table's name (its asset ID without `tables/`).
        table: String,
        /// The target table's key type, which is how the reference is stored.
        key_type: KeyType,
    },
    /// One of a declared set of names, stored as its index.
    Enum {
        /// The names, in index order.
        values: Vec<String>,
    },
    /// A set of declared names, stored as bits.
    Flags {
        /// The names, in bit order (at most 64).
        values: Vec<String>,
    },
}

impl ScalarType {
    /// An integer type without bounds.
    #[must_use]
    pub fn int(ty: IntType) -> Self {
        ScalarType::Int {
            ty,
            min: None,
            max: None,
        }
    }

    /// A float type without bounds.
    #[must_use]
    pub fn float(ty: FloatType) -> Self {
        ScalarType::Float {
            ty,
            min: None,
            max: None,
        }
    }

    /// A string with the default `max_len`.
    #[must_use]
    pub fn string() -> Self {
        ScalarType::String {
            max_len: DEFAULT_MAX_LEN,
        }
    }

    /// An asset ID of any kind.
    #[must_use]
    pub fn asset() -> Self {
        ScalarType::Asset { kinds: Vec::new() }
    }

    /// A reference to a table with the given key type.
    #[must_use]
    pub fn reference(table: &str, key_type: KeyType) -> Self {
        ScalarType::Ref {
            table: table.to_owned(),
            key_type,
        }
    }

    /// An enum over the given names.
    #[must_use]
    pub fn enumeration(values: &[&str]) -> Self {
        ScalarType::Enum {
            values: values.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    /// Flags over the given names.
    #[must_use]
    pub fn flags(values: &[&str]) -> Self {
        ScalarType::Flags {
            values: values.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    /// The type's base name in schema files.
    #[must_use]
    pub fn type_name(&self) -> &'static str {
        match self {
            ScalarType::Bool => "bool",
            ScalarType::Record(_) => "record",
            ScalarType::Int { ty, .. } => ty.name(),
            ScalarType::Float { ty, .. } => ty.name(),
            ScalarType::String { .. } => "string",
            ScalarType::Text => "text",
            ScalarType::Asset { .. } => "asset",
            ScalarType::Ref { .. } => "ref",
            ScalarType::Enum { .. } => "enum",
            ScalarType::Flags { .. } => "flags",
        }
    }

    /// The type with default attributes for a base name (`u32`, `string`, `ref` and so on). `ref` gets an
    /// empty table name and `u32` keys; `enum` and `flags` get no names.
    #[must_use]
    pub fn from_type_name(name: &str) -> Option<ScalarType> {
        if let Some(ty) = IntType::ALL.into_iter().find(|t| t.name() == name) {
            return Some(ScalarType::int(ty));
        }
        Some(match name {
            "bool" => ScalarType::Bool,
            "record" => ScalarType::Record(Vec::new()),
            "f32" => ScalarType::float(FloatType::F32),
            "f64" => ScalarType::float(FloatType::F64),
            "string" => ScalarType::string(),
            "text" => ScalarType::Text,
            "asset" => ScalarType::asset(),
            "ref" => ScalarType::Ref {
                table: String::new(),
                key_type: KeyType::U32,
            },
            "enum" => ScalarType::Enum { values: Vec::new() },
            "flags" => ScalarType::Flags { values: Vec::new() },
            _ => return None,
        })
    }

    /// Stored width of one value in the compiled form, in bytes.
    #[must_use]
    pub fn width(&self) -> usize {
        match self {
            ScalarType::Bool => 1,
            ScalarType::Record(_) => 0,
            ScalarType::Int { ty, .. } => ty.width(),
            ScalarType::Float {
                ty: FloatType::F32, ..
            } => 4,
            ScalarType::Float {
                ty: FloatType::F64, ..
            } => 8,
            ScalarType::String { .. } | ScalarType::Text | ScalarType::Asset { .. } => 4,
            ScalarType::Ref {
                key_type: KeyType::U64,
                ..
            } => 8,
            ScalarType::Ref { .. } => 4,
            ScalarType::Enum { .. } => 2,
            ScalarType::Flags { .. } => 8,
        }
    }

    /// Whether values live in the string pool.
    #[must_use]
    pub(crate) fn is_pooled(&self) -> bool {
        matches!(
            self,
            ScalarType::String { .. }
                | ScalarType::Text
                | ScalarType::Asset { .. }
                | ScalarType::Ref {
                    key_type: KeyType::String,
                    ..
                }
        )
    }

    /// The key type a key column of this type has, if it may be a key (TBL-004).
    #[must_use]
    pub fn key_type(&self) -> Option<KeyType> {
        match self {
            ScalarType::Int { ty: IntType::U32, .. } => Some(KeyType::U32),
            ScalarType::Int { ty: IntType::I32, .. } => Some(KeyType::I32),
            ScalarType::Int { ty: IntType::U64, .. } => Some(KeyType::U64),
            ScalarType::String { .. } => Some(KeyType::String),
            ScalarType::Ref { key_type, .. } => Some(*key_type),
            _ => None,
        }
    }
}

/// A column's type: a single item, a fixed-size array or a bounded list (TBL-002).
#[derive(Debug, Clone, PartialEq)]
pub enum ColumnType {
    /// One value.
    Scalar(ScalarType),
    /// Exactly `len` values.
    Array {
        /// The item type.
        item: ScalarType,
        /// Number of items.
        len: u32,
    },
    /// Zero to `max_items` values.
    List {
        /// The item type.
        item: ScalarType,
        /// Most items (default [`DEFAULT_MAX_ITEMS`]).
        max_items: u32,
    },
}

impl ColumnType {
    /// A list with the default `max_items`.
    #[must_use]
    pub fn list(item: ScalarType) -> Self {
        ColumnType::List {
            item,
            max_items: DEFAULT_MAX_ITEMS,
        }
    }

    /// The type of the value or of each item.
    #[must_use]
    pub fn item(&self) -> &ScalarType {
        match self {
            ColumnType::Scalar(t) | ColumnType::Array { item: t, .. } | ColumnType::List { item: t, .. } => t,
        }
    }

    pub(crate) fn item_mut(&mut self) -> &mut ScalarType {
        match self {
            ColumnType::Scalar(t) | ColumnType::Array { item: t, .. } | ColumnType::List { item: t, .. } => t,
        }
    }

    /// Parses a type expression of a schema file: a base name, `array<T, N>` or `list<T>`. Attributes get
    /// their defaults.
    ///
    /// # Errors
    /// A message saying what is wrong.
    pub fn parse(expr: &str) -> Result<ColumnType, String> {
        let expr = expr.trim();
        let generic = |prefix: &str| -> Option<&str> {
            expr.strip_prefix(prefix)?
                .trim_start()
                .strip_prefix('<')?
                .strip_suffix('>')
        };
        let scalar = |name: &str| -> Result<ScalarType, String> {
            let name = name.trim();
            ScalarType::from_type_name(name).ok_or_else(|| {
                if name.starts_with("array") || name.starts_with("list") {
                    "array and list items must be scalar types".to_owned()
                } else {
                    format!("unknown type `{name}`")
                }
            })
        };
        if let Some(inner) = generic("array") {
            let (item, len) = inner.rsplit_once(',').ok_or("expected `array<T, N>`")?;
            let len: u32 = len
                .trim()
                .parse()
                .map_err(|_| format!("invalid array length `{}`", len.trim()))?;
            Ok(ColumnType::Array {
                item: scalar(item)?,
                len,
            })
        } else if let Some(inner) = generic("list") {
            Ok(ColumnType::list(scalar(inner)?))
        } else {
            Ok(ColumnType::Scalar(scalar(expr)?))
        }
    }
}

impl fmt::Display for ColumnType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ColumnType::Scalar(t) => f.write_str(t.type_name()),
            ColumnType::Array { item, len } => write!(f, "array<{}, {len}>", item.type_name()),
            ColumnType::List { item, .. } => write!(f, "list<{}>", item.type_name()),
        }
    }
}

/// One column of a schema (TBL-002, TBL-003).
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnDef {
    /// The column name, `[a-z_][a-z0-9_]*`.
    pub name: String,
    /// The type and its attributes.
    pub ty: ColumnType,
    /// Whether this is the key column.
    pub key: bool,
    /// Whether the column accepts nulls.
    pub nullable: bool,
    /// The value used when a source row omits the column.
    pub default: Option<InputValue>,
}

impl ColumnDef {
    /// A required, non-key column without a default.
    #[must_use]
    pub fn new(name: &str, ty: ColumnType) -> Self {
        ColumnDef {
            name: name.to_owned(),
            ty,
            key: false,
            nullable: false,
            default: None,
        }
    }

    /// A scalar column.
    #[must_use]
    pub fn scalar(name: &str, ty: ScalarType) -> Self {
        ColumnDef::new(name, ColumnType::Scalar(ty))
    }

    /// Marks the column as the key.
    #[must_use]
    pub fn key(mut self) -> Self {
        self.key = true;
        self
    }

    /// Marks the column as nullable.
    #[must_use]
    pub fn nullable(mut self) -> Self {
        self.nullable = true;
        self
    }

    /// Sets the default.
    #[must_use]
    pub fn with_default(mut self, value: impl Into<InputValue>) -> Self {
        self.default = Some(value.into());
        self
    }
}

/// The hash of a schema's normalised encoding (TBL-012): BLAKE3, 32 bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SchemaHash(pub [u8; 32]);

impl SchemaHash {
    /// The hash as 64 lowercase hex digits.
    #[must_use]
    pub fn to_hex(&self) -> String {
        use fmt::Write as _;
        let mut s = String::with_capacity(64);
        for b in self.0 {
            let _ = write!(s, "{b:02x}");
        }
        s
    }
}

impl fmt::Display for SchemaHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for SchemaHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SchemaHash({})", self.to_hex())
    }
}

/// An ordered reference to the parts of a compound key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MultiRef {
    /// Referencing columns in target key order.
    pub columns: Vec<String>,
    /// Target table name.
    pub table: String,
}

/// A validated table schema with ordered columns and key parts, checked attributes and defaults.
#[derive(Debug, Clone)]
pub struct Schema {
    columns: Vec<ColumnDef>,
    defaults: Vec<Option<Cell>>,
    unique_sets: Vec<Vec<String>>,
    key: Vec<usize>,
    references: Vec<MultiRef>,
    by_name: HashMap<String, usize>,
    encoded: Vec<u8>,
    hash: SchemaHash,
}

impl PartialEq for Schema {
    fn eq(&self, other: &Self) -> bool {
        self.encoded == other.encoded
    }
}

impl Eq for Schema {}

impl Schema {
    /// Validates columns and builds a schema. Column order is significant: it is the order of the compiled
    /// form's columns and part of the hash.
    ///
    /// Normalises attributes: `asset` kinds are sorted.
    ///
    /// # Errors
    /// The first problem found, naming the column.
    pub fn new(columns: Vec<ColumnDef>) -> Result<Schema, SchemaError> {
        Self::with_unique_sets(columns, Vec::new())
    }

    /// Builds a schema with TBL-007 sets of one to four distinct non-key columns.
    ///
    /// # Errors
    /// An invalid column or unique set.
    pub fn with_unique_sets(
        columns: Vec<ColumnDef>,
        unique_sets: Vec<Vec<String>>,
    ) -> Result<Schema, SchemaError> {
        Self::with_constraints(columns, None, unique_sets, Vec::new())
    }

    /// Validates columns, optional compound key, unique sets and references.
    ///
    /// # Errors
    /// An invalid column or constraint.
    pub fn with_constraints(
        mut columns: Vec<ColumnDef>,
        compound: Option<Vec<String>>,
        mut unique_sets: Vec<Vec<String>>,
        mut references: Vec<MultiRef>,
    ) -> Result<Schema, SchemaError> {
        if columns.is_empty() {
            return Err(SchemaError::NoColumns);
        }
        if columns.len() > MAX_COLUMNS {
            return Err(SchemaError::TooManyColumns {
                count: columns.len(),
                max: MAX_COLUMNS,
            });
        }
        let mut by_name = HashMap::with_capacity(columns.len());
        let mut key: Option<(usize, String)> = None;
        for (index, col) in columns.iter_mut().enumerate() {
            if !ids::is_valid_column_name(&col.name) {
                return Err(SchemaError::InvalidColumnName {
                    index,
                    name: col.name.clone(),
                });
            }
            if by_name.insert(col.name.clone(), index).is_some() {
                return Err(SchemaError::DuplicateColumn {
                    name: col.name.clone(),
                });
            }
            check_column_type(col)?;
            if col.key {
                if let Some((_, first)) = key {
                    return Err(SchemaError::MultipleKeys {
                        first,
                        second: col.name.clone(),
                    });
                }
                key = Some((index, col.name.clone()));
            }
        }
        let key = if let Some(parts) = compound {
            if key.is_some() || !(2..=4).contains(&parts.len()) {
                return Err(SchemaError::Malformed(
                    "compound key requires two to four parts and no column key",
                ));
            }
            let mut key = Vec::new();
            for name in parts {
                let index = *by_name
                    .get(&name)
                    .ok_or(SchemaError::Malformed("unknown compound key column"))?;
                if key.contains(&index) {
                    return Err(SchemaError::Malformed("repeated compound key column"));
                }
                key.push(index);
            }
            key
        } else {
            vec![key.ok_or(SchemaError::NoKey)?.0]
        };
        for &index in &key {
            let col = columns.get(index).ok_or(SchemaError::NoKey)?;
            let ok = matches!(&col.ty, ColumnType::Scalar(t) if t.key_type().is_some() || (key.len() > 1 && *t == ScalarType::Bool));
            if !ok {
                return Err(SchemaError::BadKeyType {
                    column: col.name.clone(),
                    ty: col.ty.to_string(),
                });
            }
            if col.nullable {
                return Err(SchemaError::NullableKey {
                    column: col.name.clone(),
                });
            }
            if col.default.is_some() {
                return Err(SchemaError::KeyDefault {
                    column: col.name.clone(),
                });
            }
        }
        if unique_sets.len() > MAX_UNIQUE_SETS {
            return Err(SchemaError::UniqueSet("too many sets".to_owned()));
        }
        for set in &mut unique_sets {
            if !(1..=4).contains(&set.len()) {
                return Err(SchemaError::UniqueSet("expected one to four columns".to_owned()));
            }
            for name in set.iter() {
                match by_name.get(name) {
                    None => return Err(SchemaError::UniqueSet(format!("unknown column `{name}`"))),
                    Some(&index) if key.contains(&index) => {
                        return Err(SchemaError::UniqueSet(format!("key column `{name}`")));
                    }
                    Some(_) => {}
                }
            }
            set.sort_unstable();
            for (left, right) in set.iter().zip(set.iter().skip(1)) {
                if left == right {
                    return Err(SchemaError::UniqueSet(format!("repeated column `{left}`")));
                }
            }
        }
        unique_sets.sort_unstable();
        unique_sets.dedup();
        let mut defaults = Vec::with_capacity(columns.len());
        for col in &columns {
            let cell = match &col.default {
                None => None,
                Some(InputValue::Null) => {
                    return Err(SchemaError::BadDefault {
                        column: col.name.clone(),
                        error: ValueError::new(super::error::ValueErrorKind::NullNotAllowed),
                    });
                }
                Some(v) => {
                    Some(
                        normalize_cell(&col.ty, false, v).map_err(|error| SchemaError::BadDefault {
                            column: col.name.clone(),
                            error,
                        })?,
                    )
                }
            };
            defaults.push(cell);
        }
        if references.len() > MAX_COLUMNS {
            return Err(SchemaError::Malformed("too many multi-column references"));
        }
        for reference in &references {
            if !ids::is_valid_table_name(&reference.table) || !(2..=4).contains(&reference.columns.len()) {
                return Err(SchemaError::Malformed("invalid multi-column reference"));
            }
            for (i, name) in reference.columns.iter().enumerate() {
                if reference.columns.iter().take(i).any(|part| part == name)
                    || !matches!(by_name.get(name).and_then(|&index| columns.get(index)).map(|col| &col.ty),
                        Some(ColumnType::Scalar(t)) if t.key_type().is_some() || *t == ScalarType::Bool)
                {
                    return Err(SchemaError::Malformed("invalid multi-column reference part"));
                }
            }
        }
        references.sort_unstable();
        references.dedup();
        let encoded = encoding::encode_schema(&columns, &defaults, &key, &unique_sets, &references);
        let hash = SchemaHash(*blake3::hash(&encoded).as_bytes());
        Ok(Schema {
            columns,
            defaults,
            unique_sets,
            references,
            key,
            by_name,
            encoded,
            hash,
        })
    }

    /// Parses a schema file (`tables/<name>.schema.toml`). See `docs/formats/table.md` for the format.
    ///
    /// # Errors
    /// TOML syntax errors, unknown keys (named), and every check of [`Schema::new`].
    pub fn from_toml(source: &str) -> Result<Schema, SchemaError> {
        super::schema_toml::parse(source)
    }

    /// Decodes a schema from its normalised encoding (the column directory of a compiled table).
    ///
    /// # Errors
    /// Truncated or malformed input, input that is not in canonical form, and every check of
    /// [`Schema::new`].
    pub fn decode(bytes: &[u8]) -> Result<Schema, SchemaError> {
        let (columns, compound, unique_sets, references) = encoding::decode_schema(bytes)?;
        let schema = Self::with_constraints(columns, compound, unique_sets, references)?;
        if schema.encoded != bytes {
            return Err(SchemaError::NotCanonical);
        }
        Ok(schema)
    }

    /// The canonical unique sets, with column names and sets sorted.
    #[must_use]
    pub fn unique_sets(&self) -> &[Vec<String>] {
        &self.unique_sets
    }

    /// The columns in order.
    #[must_use]
    pub fn columns(&self) -> &[ColumnDef] {
        &self.columns
    }

    /// The column with this name.
    #[must_use]
    pub fn column(&self, name: &str) -> Option<&ColumnDef> {
        self.columns.get(*self.by_name.get(name)?)
    }

    /// The index of the column with this name.
    #[must_use]
    pub fn column_index(&self, name: &str) -> Option<usize> {
        self.by_name.get(name).copied()
    }

    pub(crate) fn format_version(&self) -> u16 {
        if self.encoded.get(8..10) == Some(&super::SCHEMA_ENCODING_VERSION.to_le_bytes()) {
            super::EXTENDED_FORMAT_VERSION
        } else {
            super::FORMAT_VERSION
        }
    }

    /// Column indices of the key in part order.
    #[must_use]
    pub fn key_indices(&self) -> &[usize] {
        &self.key
    }

    /// The canonical multi-column references.
    #[must_use]
    pub fn references(&self) -> &[MultiRef] {
        &self.references
    }

    /// Checks a multi-column reference's ordered part types against the target schema.
    #[must_use]
    pub fn reference_matches(&self, reference: &MultiRef, target: &Schema) -> bool {
        if reference.columns.len() < 2 || reference.columns.len() != target.key_indices().len() {
            return false;
        }
        reference
            .columns
            .iter()
            .zip(target.key_indices())
            .all(|(name, &index)| {
                let (Some(source), Some(target)) = (self.column(name), target.columns().get(index)) else {
                    return false;
                };
                match (&source.ty, &target.ty) {
                    (ColumnType::Scalar(ScalarType::Bool), ColumnType::Scalar(ScalarType::Bool)) => true,
                    (ColumnType::Scalar(source), ColumnType::Scalar(target)) => {
                        source.key_type().is_some_and(|ty| Some(ty) == target.key_type())
                    }
                    _ => false,
                }
            })
    }

    /// The index of the first key column.
    #[must_use]
    pub fn key_index(&self) -> usize {
        self.key.first().copied().unwrap_or_default()
    }

    /// The first key column.
    #[must_use]
    pub fn key_column(&self) -> &ColumnDef {
        // `key` is always a valid index: `Schema::new` sets it from the column list.
        self.columns
            .get(self.key_index())
            .unwrap_or_else(|| unreachable_column())
    }

    /// The single key type. Use the key indices for a compound key.
    #[must_use]
    pub fn key_type(&self) -> KeyType {
        self.key_column().ty.item().key_type().unwrap_or(KeyType::U32)
    }

    /// The schema hash (TBL-012).
    #[must_use]
    pub fn hash(&self) -> SchemaHash {
        self.hash
    }

    /// The normalised encoding the hash is computed over.
    #[must_use]
    pub fn encoded(&self) -> &[u8] {
        &self.encoded
    }

    pub(crate) fn default_cell(&self, column: usize) -> Option<&Cell> {
        self.defaults.get(column)?.as_ref()
    }
}

#[cold]
fn unreachable_column() -> &'static ColumnDef {
    static FALLBACK: std::sync::OnceLock<ColumnDef> = std::sync::OnceLock::new();
    FALLBACK.get_or_init(|| ColumnDef::scalar("_", ScalarType::int(IntType::U32)))
}

fn check_column_type(col: &mut ColumnDef) -> Result<(), SchemaError> {
    let name = col.name.clone();
    let bad = |message: String| SchemaError::InvalidAttribute {
        column: name.clone(),
        message,
    };
    match &col.ty {
        ColumnType::Scalar(_) => {}
        ColumnType::Array { len, .. } => {
            if *len == 0 || *len > MAX_ITEMS {
                return Err(bad(format!("array length must be 1 to {MAX_ITEMS}, not {len}")));
            }
        }
        ColumnType::List { max_items, .. } => {
            if *max_items == 0 || *max_items > MAX_ITEMS {
                return Err(bad(format!(
                    "max_items must be 1 to {MAX_ITEMS}, not {max_items}"
                )));
            }
        }
    }
    if matches!(
        col.ty,
        ColumnType::Array {
            item: ScalarType::Record(_),
            ..
        }
    ) {
        return Err(bad("arrays of records are unsupported".to_owned()));
    }
    let is_flags = matches!(col.ty.item(), ScalarType::Flags { .. });
    match col.ty.item_mut() {
        ScalarType::Record(fields) => {
            if !(1..=MAX_RECORD_FIELDS).contains(&fields.len()) {
                return Err(bad("records need one to 32 fields".to_owned()));
            }
            let mut names = std::collections::HashSet::new();
            for field in fields {
                if !ids::is_valid_column_name(&field.name) || !names.insert(field.name.clone()) {
                    return Err(bad(format!("invalid or repeated field `{}`", field.name)));
                }
                if field.key || matches!(field.ty.item(), ScalarType::Record(_)) {
                    return Err(bad(format!("invalid record field `{}`", field.name)));
                }
                check_column_type(field)?;
                if let Some(default) = &field.default {
                    normalize_cell(&field.ty, false, default).map_err(|error| SchemaError::BadDefault {
                        column: format!("{name}.{}", field.name),
                        error,
                    })?;
                }
            }
        }
        ScalarType::Bool | ScalarType::Text => {}
        ScalarType::Int { ty, min, max } => {
            for (label, b) in [("min", *min), ("max", *max)] {
                if let Some(b) = b
                    && (b < ty.min_value() || b > ty.max_value())
                {
                    return Err(bad(format!("{label} {b} is outside the range of {}", ty.name())));
                }
            }
            if let (Some(lo), Some(hi)) = (*min, *max)
                && lo > hi
            {
                return Err(bad(format!("min {lo} is greater than max {hi}")));
            }
        }
        ScalarType::Float { ty, min, max } => {
            for (label, b) in [("min", *min), ("max", *max)] {
                if let Some(b) = b {
                    if !b.is_finite() {
                        return Err(bad(format!("{label} must be finite")));
                    }
                    if *ty == FloatType::F32 && !(b as f32).is_finite() {
                        return Err(bad(format!("{label} {b} is outside the range of f32")));
                    }
                }
            }
            if let (Some(lo), Some(hi)) = (*min, *max)
                && lo > hi
            {
                return Err(bad(format!("min {lo} is greater than max {hi}")));
            }
            // Normalise -0.0 to 0.0 so equal bounds hash equally.
            for b in [min, max].into_iter().flatten() {
                if *b == 0.0 {
                    *b = 0.0;
                }
            }
        }
        ScalarType::String { max_len } => {
            if *max_len > MAX_STRING_LEN {
                return Err(bad(format!(
                    "max_len must be at most {MAX_STRING_LEN}, not {max_len}"
                )));
            }
        }
        ScalarType::Asset { kinds } => {
            kinds.sort();
            for k in kinds.iter() {
                if !ids::is_known_asset_kind(k) {
                    return Err(bad(format!("unknown asset kind `{k}`")));
                }
            }
            if let Some(w) = kinds.windows(2).find(|w| w.first() == w.get(1)) {
                return Err(bad(format!(
                    "asset kind `{}` listed twice",
                    w.first().map_or("", |s| s)
                )));
            }
        }
        ScalarType::Ref { table, .. } => {
            if !ids::is_valid_table_name(table) {
                return Err(bad(format!("invalid ref table name `{table}`")));
            }
        }
        ScalarType::Enum { values } | ScalarType::Flags { values } => {
            let (kind, max) = if is_flags {
                ("flags", MAX_FLAGS)
            } else {
                ("enum", MAX_ENUM_VALUES)
            };
            if values.is_empty() || values.len() > max {
                return Err(bad(format!(
                    "{kind} must declare 1 to {max} names, not {}",
                    values.len()
                )));
            }
            let mut seen = std::collections::HashSet::new();
            for v in values.iter() {
                if !ids::is_valid_symbol(v) {
                    return Err(bad(format!("invalid {kind} name `{v}`")));
                }
                if !seen.insert(v.as_str()) {
                    return Err(bad(format!("{kind} name `{v}` declared twice")));
                }
            }
        }
    }
    Ok(())
}
