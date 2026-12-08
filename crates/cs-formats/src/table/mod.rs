//! Data tables (spec/specs/11-tables.md): the schema model, schema files and the schema hash, the table
//! builder, and the compiled binary form with its reader.
//!
//! - [`Schema`] (TBL-001 to TBL-004, TBL-012): columns, types, attributes, key parts and the hash over
//!   the normalised encoding. [`Schema::from_toml`] reads `tables/<name>.schema.toml`.
//! - [`TableBuilder`] (TBL-022, TBL-032): checks rows given as column-name/value maps and writes the compiled
//!   form deterministically, rows sorted by key. References go through a [`RefResolver`] hook.
//! - [`Table`] (TBL-030, TBL-040, TBL-041): validates a compiled table up front, then gives lookup by key
//!   (binary search), typed column access ([`Table::column`], [`typed_table!`](crate::typed_table)) and
//!   by-name access returning [`Value`]s. Tables are immutable.
//! - [`validate`]: the `table` kind validator for `cs-pack build` (PKG-091).
//!
//! The binary layouts are documented in `docs/formats/table.md`; any change to them is a format change
//! (ARCH-012) that bumps [`FORMAT_VERSION`].

mod builder;
mod check;
mod encoding;
mod error;
pub mod ids;
mod layout;
mod read;
mod schema;
mod schema_toml;
pub mod source;
mod typed;
mod value;
mod write;

pub use builder::{
    AssetLookup, BuildError, BuiltTable, CellInput, Lookup, NoResolver, RefResolver, RefTarget, RowError,
    RowErrorKind, RowInput, TableBuilder, UncheckedRef, check_value,
};
pub use encoding::{SCHEMA_ENCODING_VERSION, SCHEMA_MAGIC};
pub use error::{SchemaError, TableError, ValueError, ValueErrorKind};
pub use layout::{
    COLUMN_ENTRY_SIZE, DEFAULT_MAX_TABLE_BYTES, EXTENDED_FORMAT_VERSION, FORMAT_VERSION, HEADER_SIZE, MAGIC,
};
pub use read::{ReadOptions, RowRef, Table, TableInfo, validate, validate_with};
pub use schema::{
    ColumnDef, ColumnType, DEFAULT_MAX_ITEMS, DEFAULT_MAX_LEN, FloatType, IntType, KeyType, MAX_COLUMNS,
    MAX_ENUM_VALUES, MAX_FLAGS, MAX_ITEMS, MAX_STRING_LEN, MultiRef, ScalarType, Schema, SchemaHash,
};
pub use source::{
    CompiledSource, SourceError, SourceFormat, SourceLoc, SourceOptions, UncheckedSourceRef, compile,
    compile_format, compile_with_schema, read_schema,
};
pub use typed::{
    BindError, Bindable, CellKind, ColumnHandle, Elems, ElemsView, EnumIndex, FlagBits, ItemKind, Nullable,
    Str, TypedColumn,
};
pub use value::{FlagSet, InputValue, KeyPart, KeyRef, KeyTuple, KeyValue, Value};
