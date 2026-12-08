//! Error types of the table format.

use super::schema::SchemaHash;

/// A problem with a schema (a schema file, a programmatic schema or a compiled table's column directory).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum SchemaError {
    /// A unique set is invalid.
    #[error("unique set: {0}")]
    UniqueSet(String),
    /// The schema file is not valid TOML.
    #[error("schema is not valid TOML: {0}")]
    Toml(String),
    /// A key the schema format does not define.
    #[error("{at}: unknown key `{key}`")]
    UnknownKey {
        /// Where: `top level` or a column.
        at: String,
        /// The key.
        key: String,
    },
    /// A required key is missing.
    #[error("{at}: missing key `{key}`")]
    MissingKey {
        /// Where.
        at: String,
        /// The key.
        key: String,
    },
    /// A key has a value of the wrong TOML type.
    #[error("{at}: `{key}` must be {expected}")]
    WrongKeyType {
        /// Where.
        at: String,
        /// The key.
        key: String,
        /// What it must be.
        expected: &'static str,
    },
    /// A type expression could not be parsed.
    #[error("{at}: invalid type `{ty}`: {reason}")]
    InvalidType {
        /// Where.
        at: String,
        /// The type expression.
        ty: String,
        /// Why.
        reason: String,
    },
    /// An attribute that the column's type does not have.
    #[error("{at}: attribute `{attr}` does not apply to type `{ty}`")]
    AttributeNotApplicable {
        /// Where.
        at: String,
        /// The attribute.
        attr: String,
        /// The column type.
        ty: String,
    },
    /// No columns.
    #[error("a schema needs at least one column")]
    NoColumns,
    /// Too many columns.
    #[error("{count} columns; at most {max} are allowed")]
    TooManyColumns {
        /// Columns given.
        count: usize,
        /// The limit.
        max: usize,
    },
    /// A column name that is not `[a-z_][a-z0-9_]*` (at most 64 bytes).
    #[error("column {index}: invalid column name `{name}`")]
    InvalidColumnName {
        /// Column position.
        index: usize,
        /// The name.
        name: String,
    },
    /// Two columns with one name.
    #[error("column `{name}` declared twice")]
    DuplicateColumn {
        /// The name.
        name: String,
    },
    /// No key column.
    #[error("no key column: exactly one column needs `key = true`")]
    NoKey,
    /// More than one key column.
    #[error("columns `{first}` and `{second}` are both keys; a table has exactly one key column")]
    MultipleKeys {
        /// First key column.
        first: String,
        /// Second key column.
        second: String,
    },
    /// The key column's type is not `u32`, `i32`, `u64` or `string` (TBL-004).
    #[error("key column `{column}` has type `{ty}`; keys are u32, i32, u64 or string")]
    BadKeyType {
        /// The column.
        column: String,
        /// Its type.
        ty: String,
    },
    /// The key column is nullable.
    #[error("key column `{column}` cannot be nullable")]
    NullableKey {
        /// The column.
        column: String,
    },
    /// The key column has a default.
    #[error("key column `{column}` cannot have a default")]
    KeyDefault {
        /// The column.
        column: String,
    },
    /// An attribute value that is out of range or malformed.
    #[error("column `{column}`: {message}")]
    InvalidAttribute {
        /// The column.
        column: String,
        /// What is wrong.
        message: String,
    },
    /// A default that is not a valid value of the column.
    #[error("column `{column}`: invalid default: {error}")]
    BadDefault {
        /// The column.
        column: String,
        /// Why.
        error: ValueError,
    },
    /// A binary schema encoding is truncated or malformed.
    #[error("schema encoding is malformed: {0}")]
    Malformed(&'static str),
    /// A binary schema encoding is valid but not in normalised form.
    #[error("schema encoding is not in normalised form")]
    NotCanonical,
}

/// Why a value does not fit its column.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ValueErrorKind {
    /// Invalid named record field.
    #[error("{0}")]
    RecordField(String),
    /// The value has the wrong kind.
    #[error("expected {expected}, found {found}")]
    WrongType {
        /// What the column takes.
        expected: String,
        /// What was given.
        found: &'static str,
    },
    /// A number outside the type's range or the column's `min`/`max`.
    #[error("{value} is out of range ({range})")]
    OutOfRange {
        /// The value.
        value: String,
        /// The allowed range.
        range: String,
    },
    /// NaN or an infinity.
    #[error("{0} is not a finite number")]
    NotFinite(String),
    /// A string longer than `max_len`.
    #[error("string is {len} bytes; at most {max_len} are allowed")]
    StringTooLong {
        /// Its length in bytes.
        len: usize,
        /// The limit.
        max_len: u32,
    },
    /// Not a valid string ID (STR-002).
    #[error("`{0}` is not a valid string ID")]
    InvalidTextId(String),
    /// Not a valid asset ID (PKG-010).
    #[error("`{0}` is not a valid asset ID")]
    InvalidAssetId(String),
    /// A name the enum does not declare.
    #[error("`{value}` is not one of {allowed}")]
    UnknownEnumValue {
        /// The name given.
        value: String,
        /// The declared names.
        allowed: String,
    },
    /// A name the flags do not declare.
    #[error("`{value}` is not one of {allowed}")]
    UnknownFlag {
        /// The name given.
        value: String,
        /// The declared names.
        allowed: String,
    },
    /// A flag named twice.
    #[error("flag `{0}` given twice")]
    DuplicateFlag(String),
    /// An array with the wrong number of items.
    #[error("expected exactly {expected} items, found {found}")]
    WrongItemCount {
        /// The array length.
        expected: u32,
        /// Items given.
        found: usize,
    },
    /// A list with too many items.
    #[error("{found} items; at most {max} are allowed")]
    TooManyItems {
        /// The limit.
        max: u32,
        /// Items given.
        found: usize,
    },
    /// A null in a column that is not nullable.
    #[error("null is not allowed: the column is not nullable")]
    NullNotAllowed,
}

/// A value error, with the item position for `array`, `list` and `flags` values.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{}{kind}", item.map(|i| format!("item {i}: ")).unwrap_or_default())]
pub struct ValueError {
    /// The 0-based item index, when the error is in one item of a list.
    pub item: Option<usize>,
    /// What is wrong.
    pub kind: ValueErrorKind,
}

impl ValueError {
    pub(crate) fn new(kind: ValueErrorKind) -> Self {
        ValueError { item: None, kind }
    }

    pub(crate) fn at_item(mut self, item: usize) -> Self {
        self.item = Some(item);
        self
    }
}

/// Why a compiled table was rejected by the reader or validator.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum TableError {
    /// The input is larger than the configured limit; nothing was parsed.
    #[error("table is {len} bytes; the limit is {max}")]
    TooLarge {
        /// Input size.
        len: usize,
        /// The limit.
        max: usize,
    },
    /// The input is shorter than the header or than the size the header records.
    #[error("table is truncated: {0}")]
    Truncated(&'static str),
    /// Wrong magic number.
    #[error("not a compiled table (bad magic number)")]
    BadMagic,
    /// A format version this build does not read.
    #[error("unsupported table format version {0}")]
    UnsupportedVersion(u16),
    /// A structural problem: a bad offset, count, size or reserved field.
    #[error("malformed table: {0}")]
    Malformed(String),
    /// The column directory is not a valid schema encoding.
    #[error("malformed column directory: {0}")]
    BadSchema(SchemaError),
    /// The header's schema hash is not the hash of the column directory.
    #[error("schema hash in header does not match the column directory")]
    HashMismatch,
    /// The table was built with a different schema than the caller expects (TBL-012).
    #[error("table was built with schema {found}, expected {expected}")]
    SchemaMismatch {
        /// The schema the caller expects.
        expected: SchemaHash,
        /// The schema the table was built with.
        found: SchemaHash,
    },
    /// A stored value is invalid for its column.
    #[error("column `{column}`, row {row}: {message}")]
    BadValue {
        /// The column.
        column: String,
        /// The row (in key order).
        row: usize,
        /// What is wrong.
        message: String,
    },
}
