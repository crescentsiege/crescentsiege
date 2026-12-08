//! Table access for rules (TBL-040, ARCH-055): `tables.<name>` with `:get`, `:find` and `:count`.
//!
//! The host reads tables only through [`TableSource`] and [`ScriptTable`], so it does not depend on how
//! tables are stored. [`CompiledTables`] implements them over compiled tables
//! ([`cs_formats::table::Table`]), which is what `cs-profile`'s `EffectiveTables::open` and `open_from`
//! return once a profile's tables are loaded and checked against their effective schemas (TBL-012).

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use cs_formats::table::{ColumnType, KeyPart, KeyRef, KeyType, ScalarType, Table, Value as CellValue};

use crate::value::{Value, is_left_out};

/// One table as rules see it: rows in key order, a key of one or more parts (TBL-005), and columns read by
/// name.
pub trait ScriptTable: Send + Sync + fmt::Debug {
    /// Number of rows.
    fn len(&self) -> usize;

    /// Whether the table has no rows.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Number of key parts: 1 for a one-column key, 2 to 4 for a compound key.
    fn key_parts(&self) -> usize;

    /// The column names, in schema order.
    fn columns(&self) -> &[String];

    /// The index of the row whose whole key is `key` (one value per key part, in key-part order), if there
    /// is one. A key of the wrong number of parts, or a part of the wrong type or out of its range, finds
    /// nothing.
    fn get(&self, key: &[Value]) -> Option<usize>;

    /// The indices of the rows whose leading key parts equal `prefix` (1 to [`key_parts`](Self::key_parts)
    /// values). Rows are sorted by key, so they are contiguous.
    fn find(&self, prefix: &[Value]) -> Range<usize>;

    /// The value of a column in a row: `Ok(None)` for an unknown column or row, and for a stored value the
    /// rule value mapping leaves out (an integer beyond ±2^53, or a list holding one: ARCH-055, Q-1626);
    /// `Err` for a value the table cannot read.
    ///
    /// # Errors
    /// A message naming the problem.
    fn cell(&self, row: usize, column: &str) -> Result<Option<Value>, String>;
}

/// The tables rules can read, by name.
pub trait TableSource: Send + Sync + fmt::Debug {
    /// Every table name, sorted.
    fn names(&self) -> Vec<String>;

    /// One table.
    fn table(&self, name: &str) -> Option<Arc<dyn ScriptTable>>;
}

/// No tables.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoTables;

impl TableSource for NoTables {
    fn names(&self) -> Vec<String> {
        Vec::new()
    }

    fn table(&self, _name: &str) -> Option<Arc<dyn ScriptTable>> {
        None
    }
}

/// Compiled tables by name: the adapter between loaded profile tables and rules.
///
/// For each table a loaded profile defines, open it with the profile's effective schema and insert it:
///
/// ```text
/// let mut tables = CompiledTables::new();
/// for (name, _) in profile.tables().iter() {
///     tables.insert(name, profile.tables().open_from(&source, name)?);
/// }
/// ```
#[derive(Debug, Clone, Default)]
pub struct CompiledTables {
    tables: BTreeMap<String, Arc<CompiledTable>>,
}

impl CompiledTables {
    /// No tables.
    #[must_use]
    pub fn new() -> Self {
        CompiledTables::default()
    }

    /// Adds or replaces a table.
    pub fn insert(&mut self, name: &str, table: Table) {
        self.tables
            .insert(name.to_owned(), Arc::new(CompiledTable::new(table)));
    }

    /// Adds a table, builder style.
    #[must_use]
    pub fn with(mut self, name: &str, table: Table) -> Self {
        self.insert(name, table);
        self
    }

    /// Number of tables.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tables.len()
    }

    /// Whether there are no tables.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }
}

impl TableSource for CompiledTables {
    fn names(&self) -> Vec<String> {
        self.tables.keys().cloned().collect()
    }

    fn table(&self, name: &str) -> Option<Arc<dyn ScriptTable>> {
        self.tables
            .get(name)
            .map(|t| Arc::clone(t) as Arc<dyn ScriptTable>)
    }
}

/// One compiled table seen through [`ScriptTable`].
///
/// Its key parts (TBL-005) come from the compiled table's own column directory (TBL-013): one for a
/// one-column key, 2 to 4 for a compound key, in key-part order.
#[derive(Debug)]
pub struct CompiledTable {
    table: Table,
    columns: Vec<String>,
    parts: Vec<PartType>,
}

/// The stored type of one key part (TBL-004).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PartType {
    /// `u32`, `i32`, `u64` or `string`, or a `ref` storing one of these.
    Key(KeyType),
    /// `bool` (compound keys only).
    Bool,
    /// Anything else. A table the reader admitted never has one; a value never matches it.
    Other,
}

impl CompiledTable {
    /// Wraps a compiled table.
    #[must_use]
    pub fn new(table: Table) -> Self {
        let schema = table.schema();
        let columns = schema.columns().iter().map(|c| c.name.clone()).collect();
        let parts = schema
            .key_indices()
            .iter()
            .map(|&i| match schema.columns().get(i).map(|c| &c.ty) {
                Some(ColumnType::Scalar(ScalarType::Bool)) => PartType::Bool,
                Some(ColumnType::Scalar(ty)) => ty.key_type().map_or(PartType::Other, PartType::Key),
                _ => PartType::Other,
            })
            .collect();
        CompiledTable {
            table,
            columns,
            parts,
        }
    }

    /// The compiled table.
    #[must_use]
    pub fn table(&self) -> &Table {
        &self.table
    }

    /// The rule values `key` as key parts of this table, in order, if each has its part's type and range;
    /// `key` has 1 to [`key_parts`](ScriptTable::key_parts) values.
    fn parts_of<'a>(&self, key: &'a [Value], buf: &'a mut [KeyPart<'a>; 4]) -> Option<&'a [KeyPart<'a>]> {
        if key.is_empty() || key.len() > self.parts.len() {
            return None;
        }
        for ((slot, value), ty) in buf.iter_mut().zip(key).zip(&self.parts) {
            *slot = part(*ty, value)?;
        }
        buf.get(..key.len())
    }
}

/// One rule value as a key part of type `ty`, if it has that type and fits its range.
fn part(ty: PartType, v: &Value) -> Option<KeyPart<'_>> {
    match (ty, v) {
        (PartType::Key(KeyType::U32), Value::Int(i)) => u32::try_from(*i).ok().map(KeyPart::U32),
        (PartType::Key(KeyType::I32), Value::Int(i)) => i32::try_from(*i).ok().map(KeyPart::I32),
        (PartType::Key(KeyType::U64), Value::Int(i)) => u64::try_from(*i).ok().map(KeyPart::U64),
        (PartType::Key(KeyType::String), Value::Str(s)) => Some(KeyPart::Str(s)),
        (PartType::Bool, Value::Bool(b)) => Some(KeyPart::Bool(*b)),
        _ => None,
    }
}

/// A one-column key as the reader's lookup key.
fn single(p: KeyPart<'_>) -> KeyRef<'_> {
    match p {
        KeyPart::Bool(b) => KeyRef::Bool(b),
        KeyPart::U32(v) => KeyRef::U32(v),
        KeyPart::I32(v) => KeyRef::I32(v),
        KeyPart::U64(v) => KeyRef::U64(v),
        KeyPart::Str(s) => KeyRef::Str(s),
    }
}

impl ScriptTable for CompiledTable {
    fn len(&self) -> usize {
        self.table.len()
    }

    fn key_parts(&self) -> usize {
        self.parts.len()
    }

    fn columns(&self) -> &[String] {
        &self.columns
    }

    fn get(&self, key: &[Value]) -> Option<usize> {
        if key.len() != self.parts.len() {
            return None;
        }
        let mut buf = [KeyPart::Bool(false); 4];
        match self.parts_of(key, &mut buf)? {
            [one] => self.table.find(single(*one)),
            whole => self.table.find_tuple(whole),
        }
    }

    fn find(&self, prefix: &[Value]) -> Range<usize> {
        let mut buf = [KeyPart::Bool(false); 4];
        match self.parts_of(prefix, &mut buf) {
            // A one-column key: the whole key, found by the reader's typed search.
            Some([one]) if self.parts.len() == 1 => match self.table.find(single(*one)) {
                Some(i) => i..i.saturating_add(1),
                None => 0..0,
            },
            Some(leading) => self.table.find_prefix(leading),
            None => 0..0,
        }
    }

    fn cell(&self, row: usize, column: &str) -> Result<Option<Value>, String> {
        if row >= self.table.len() || self.table.schema().column(column).is_none() {
            return Ok(None);
        }
        Ok(self
            .table
            .value_by_name(row, column)
            .and_then(|v| from_cell(&v))
            .filter(|v| !is_left_out(v)))
    }
}

/// Converts a stored value to a rule value; `None` for an unsigned integer beyond `i64` (and a list holding
/// one), which the mapping leaves out like any integer beyond ±2^53.
fn from_cell(v: &CellValue<'_>) -> Option<Value> {
    Some(match v {
        CellValue::Null => Value::Nil,
        CellValue::Bool(b) => Value::Bool(*b),
        CellValue::Int(i) => Value::Int(*i),
        CellValue::UInt(u) => Value::Int(i64::try_from(*u).ok()?),
        CellValue::F32(f) => Value::Real(f64::from(*f)),
        CellValue::F64(f) => Value::Real(*f),
        CellValue::Str(s) | CellValue::Text(s) | CellValue::Asset(s) => Value::Str((*s).to_owned()),
        CellValue::Enum { name, .. } => Value::Enum((*name).to_owned()),
        CellValue::Flags(set) => Value::Flags(set.names().map(str::to_owned).collect()),
        CellValue::List(items) => Value::List(items.iter().map(from_cell).collect::<Option<_>>()?),
    })
}
