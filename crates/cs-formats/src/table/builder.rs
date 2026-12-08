//! The in-memory table builder: takes rows as column-name/value maps, checks them against the schema
//! (TBL-002, TBL-003, TBL-022), checks references through a resolver hook, sorts rows by key and writes the
//! compiled form (TBL-030, TBL-032).

use std::collections::{HashMap, hash_map::Entry};
use std::fmt;
use std::hash::{Hash, Hasher};

use super::check::normalize_cell;
use super::error::{ValueError, ValueErrorKind};
use super::schema::{ColumnType, KeyType, ScalarType, Schema, SchemaHash};
use super::value::{Cell, InputValue, KeyRef, KeyValue, Scalar};
use super::write;

/// The answer of a [`RefResolver`] about a key of another table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lookup {
    /// The target table has the key.
    Found,
    /// The target table is known and does not have the key: a build error.
    Missing,
    /// The resolver cannot see the target table (for example, it is in another package): the reference is
    /// reported back as unchecked.
    Unknown,
}

/// The answer of a [`RefResolver`] about an asset ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetLookup<'a> {
    /// The asset exists and has this kind (PKG-050).
    Found {
        /// The asset's kind.
        kind: &'a str,
    },
    /// The asset is known not to exist: a build error.
    Missing,
    /// The resolver cannot tell: reported back as unchecked.
    Unknown,
}

/// The hook the builder checks `ref` and `asset` values through. Both methods default to
/// [`Lookup::Unknown`], so a resolver implements only what it can see.
///
/// A closure `Fn(&str, KeyRef<'_>) -> Lookup` is a resolver for table keys.
pub trait RefResolver {
    /// Whether `table` has a row with `key`.
    fn table_key(&self, table: &str, key: KeyRef<'_>) -> Lookup {
        let _ = (table, key);
        Lookup::Unknown
    }

    /// The kind of the asset `id`.
    fn asset_kind(&self, id: &str) -> AssetLookup<'_> {
        let _ = id;
        AssetLookup::Unknown
    }
}

/// A resolver that knows nothing: every reference to another table is reported as unchecked.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoResolver;

impl RefResolver for NoResolver {}

impl<F> RefResolver for F
where
    F: Fn(&str, KeyRef<'_>) -> Lookup,
{
    fn table_key(&self, table: &str, key: KeyRef<'_>) -> Lookup {
        self(table, key)
    }
}

/// One cell of a source row.
#[derive(Debug, Clone, PartialEq)]
pub struct CellInput<L> {
    /// The column name.
    pub column: String,
    /// The value.
    pub value: InputValue,
    /// Where the cell is in the source, if the source can say.
    pub location: Option<L>,
}

/// A source row: column-name/value pairs plus an opaque source location (for example file and line) that
/// errors carry back. Columns the row omits take their default, or null when nullable.
#[derive(Debug, Clone, PartialEq)]
pub struct RowInput<L> {
    /// Where the row is in the source.
    pub location: L,
    /// The cells, in source order.
    pub cells: Vec<CellInput<L>>,
}

impl<L> RowInput<L> {
    /// An empty row at `location`.
    pub fn new(location: L) -> Self {
        RowInput {
            location,
            cells: Vec::new(),
        }
    }

    /// Adds a cell.
    #[must_use]
    pub fn with(mut self, column: impl Into<String>, value: impl Into<InputValue>) -> Self {
        self.push(column, value, None);
        self
    }

    /// Adds a cell with its own source location.
    #[must_use]
    pub fn with_at(mut self, column: impl Into<String>, value: impl Into<InputValue>, location: L) -> Self {
        self.push(column, value, Some(location));
        self
    }

    /// Adds a cell.
    pub fn push(&mut self, column: impl Into<String>, value: impl Into<InputValue>, location: Option<L>) {
        self.cells.push(CellInput {
            column: column.into(),
            value: value.into(),
            location,
        });
    }
}

impl<L: Default> Default for RowInput<L> {
    fn default() -> Self {
        RowInput::new(L::default())
    }
}

/// What is wrong with a row.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum RowErrorKind {
    /// The row names a column the schema does not have.
    #[error("unknown column")]
    UnknownColumn,
    /// The row gives a column twice.
    #[error("column given twice")]
    DuplicateColumn,
    /// The row omits a column that has no default and is not nullable.
    #[error("missing required value")]
    MissingRequired,
    /// The value does not fit the column: wrong type, out of range, string over its limit and so on.
    #[error("{0}")]
    Value(ValueError),
    /// Another row has the same key.
    #[error("duplicate key {key} (first used by row {first_row})")]
    DuplicateKey {
        /// The key.
        key: KeyValue,
        /// The row that has it first.
        first_row: usize,
    },
    /// Another row has the same values in a unique set.
    #[error("duplicate unique set ({}) (first used by row {first_row})", columns.join(", "))]
    DuplicateUnique {
        /// The set's columns.
        columns: Vec<String>,
        /// The row that has these values first.
        first_row: usize,
    },
    /// A `ref` to a key the target table does not have.
    #[error("{}no row with key {key} in table `{table}`", item_prefix(*item))]
    MissingRef {
        /// The target table.
        table: String,
        /// The key.
        key: KeyValue,
        /// The item, for arrays and lists.
        item: Option<usize>,
    },
    /// An `asset` value naming an asset that does not exist.
    #[error("{}asset `{asset}` does not exist", item_prefix(*item))]
    MissingAsset {
        /// The asset ID.
        asset: String,
        /// The item, for arrays and lists.
        item: Option<usize>,
    },
    /// An `asset` value naming an asset of a kind the column does not allow.
    #[error("{}asset `{asset}` has kind `{kind}`; the column allows {}", item_prefix(*item), allowed.join(", "))]
    AssetKindNotAllowed {
        /// The asset ID.
        asset: String,
        /// Its kind.
        kind: String,
        /// The kinds the column allows.
        allowed: Vec<String>,
        /// The item, for arrays and lists.
        item: Option<usize>,
    },
}

fn item_prefix(item: Option<usize>) -> String {
    item.map(|i| format!("item {i}: ")).unwrap_or_default()
}

/// A row that failed, with everything needed to name the place in the source (TBL-022).
#[derive(Debug, Clone, PartialEq)]
pub struct RowError<L> {
    /// The row's 0-based index in the order rows were pushed.
    pub row: usize,
    /// The row's source location.
    pub row_location: L,
    /// The column, when the error is about one.
    pub column: Option<String>,
    /// The cell's source location, when the row supplied one.
    pub cell_location: Option<L>,
    /// For uniqueness errors, the source location of the first row with the same values.
    pub related_location: Option<L>,
    /// What is wrong.
    pub kind: RowErrorKind,
}

impl<L> RowError<L> {
    /// The most precise location: the cell's if known, else the row's.
    pub fn location(&self) -> &L {
        self.cell_location.as_ref().unwrap_or(&self.row_location)
    }
}

impl<L: fmt::Display> fmt::Display for RowError<L> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: row {}", self.location(), self.row)?;
        if let Some(c) = &self.column {
            write!(f, ", column `{c}`")?;
        }
        write!(f, ": {}", self.kind)?;
        if let Some(r) = &self.related_location {
            write!(f, " (at {r})")?;
        }
        Ok(())
    }
}

impl<L: fmt::Display + fmt::Debug> std::error::Error for RowError<L> {}

/// Why [`TableBuilder::finish`] failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum BuildError<L> {
    /// One or more rows are invalid; every error found is listed, in row order.
    #[error("{} invalid row value(s)", .0.len())]
    Rows(Vec<RowError<L>>),
    /// The table does not fit the compiled form's 32-bit offsets and counts.
    #[error("table too large for the compiled form: {0}")]
    TooLarge(String),
}

/// What an unchecked reference points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefTarget {
    /// A key of another table.
    Key {
        /// The table.
        table: String,
        /// The key.
        key: KeyValue,
    },
    /// An asset, possibly restricted to kinds.
    Asset {
        /// The asset ID.
        id: String,
        /// The kinds the column allows (empty: any).
        kinds: Vec<String>,
    },
}

/// A reference the resolver could not check; the caller decides what to do with it.
#[derive(Debug, Clone, PartialEq)]
pub struct UncheckedRef<L> {
    /// The row's 0-based push index.
    pub row: usize,
    /// The cell's location, or the row's.
    pub location: L,
    /// The column.
    pub column: String,
    /// The item, for arrays and lists.
    pub item: Option<usize>,
    /// The target.
    pub target: RefTarget,
}

/// A compiled table: its bytes plus the references that could not be checked.
#[derive(Debug, Clone)]
pub struct BuiltTable<L> {
    bytes: Vec<u8>,
    rows: usize,
    schema_hash: SchemaHash,
    unchecked: Vec<UncheckedRef<L>>,
}

impl<L> BuiltTable<L> {
    /// The compiled bytes (TBL-030).
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Takes the compiled bytes.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    /// Number of rows.
    #[must_use]
    pub fn row_count(&self) -> usize {
        self.rows
    }

    /// The hash of the schema the table was built with.
    #[must_use]
    pub fn schema_hash(&self) -> SchemaHash {
        self.schema_hash
    }

    /// References the resolver could not check, in row order.
    #[must_use]
    pub fn unchecked(&self) -> &[UncheckedRef<L>] {
        &self.unchecked
    }
}

struct StoredRow<L> {
    input_index: usize,
    location: L,
    cell_locations: Vec<Option<L>>,
    key: KeyValue,
    cells: Vec<Cell>,
}

// The builder only stores normalized, finite floats. Match their numeric equality when hashing zero.
#[derive(PartialEq)]
struct FiniteCell<'a>(&'a Cell);

impl Eq for FiniteCell<'_> {}

impl Hash for FiniteCell<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        fn scalar<H: Hasher>(value: &Scalar, state: &mut H) {
            std::mem::discriminant(value).hash(state);
            match value {
                Scalar::Bool(value) => value.hash(state),
                Scalar::I(value) => value.hash(state),
                Scalar::U(value) | Scalar::Flags(value) => value.hash(state),
                Scalar::F(value) => {
                    let bits = if *value == 0.0 { 0 } else { value.to_bits() };
                    bits.hash(state);
                }
                Scalar::Str(value) => value.hash(state),
                Scalar::Enum(value) => value.hash(state),
                Scalar::Record(fields) => {
                    for field in fields {
                        FiniteCell(field).hash(state);
                    }
                }
            }
        }

        std::mem::discriminant(self.0).hash(state);
        match self.0 {
            Cell::Null => {}
            Cell::One(value) => scalar(value, state),
            Cell::Many(values) => {
                values.len().hash(state);
                for value in values {
                    scalar(value, state);
                }
            }
        }
    }
}

/// Builds one compiled table from rows.
///
/// ```
/// use cs_formats::table::{Schema, TableBuilder, RowInput, NoResolver};
/// let schema = Schema::from_toml(r#"
///     [[column]]
///     name = "id"
///     type = "u32"
///     key = true
///     [[column]]
///     name = "name"
///     type = "string"
/// "#).unwrap();
/// let mut b = TableBuilder::new(&schema);
/// b.push_row(RowInput::new("line 1").with("id", 2u32).with("name", "two"));
/// b.push_row(RowInput::new("line 2").with("id", 1u32).with("name", "one"));
/// let built = b.finish(&NoResolver).unwrap();
/// let table = cs_formats::table::Table::from_bytes(built.bytes()).unwrap();
/// assert_eq!(table.find(1u32), Some(0));
/// ```
#[derive(Debug)]
pub struct TableBuilder<L = ()> {
    schema: Schema,
    name: Option<String>,
    rows: Vec<StoredRow<L>>,
    keys: HashMap<KeyValue, (usize, L)>,
    errors: Vec<RowError<L>>,
    pushed: usize,
}

impl<L> fmt::Debug for StoredRow<L> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredRow")
            .field("input_index", &self.input_index)
            .finish_non_exhaustive()
    }
}

fn scalar_items(cell: &Cell) -> impl Iterator<Item = (Option<usize>, &Scalar)> {
    let (single, many) = match cell {
        Cell::Null => (None, &[][..]),
        Cell::One(value) => (Some(value), &[][..]),
        Cell::Many(values) => (None, values.as_slice()),
    };
    single
        .into_iter()
        .map(|value| (None, value))
        .chain(many.iter().enumerate().map(|(index, value)| (Some(index), value)))
}

fn reference_items(cell: &Cell, field: Option<usize>) -> impl Iterator<Item = (Option<usize>, &Scalar)> {
    let (single, records) = match (cell, field) {
        (_, None) => (Some(cell), &[][..]),
        (Cell::One(Scalar::Record(fields)), Some(field)) => (fields.get(field), &[][..]),
        (Cell::Many(records), Some(_)) => (None, records.as_slice()),
        _ => (None, &[][..]),
    };
    single
        .into_iter()
        .flat_map(scalar_items)
        .chain(records.iter().enumerate().flat_map(move |(index, record)| {
            let cell = match record {
                Scalar::Record(fields) => field.and_then(|field| fields.get(field)),
                _ => None,
            };
            cell.into_iter()
                .flat_map(scalar_items)
                .map(move |(_, value)| (Some(index), value))
        }))
}

fn key_cell(col: &super::ColumnDef, cell: &Cell) -> Option<KeyValue> {
    let Cell::One(scalar) = cell else { return None };
    if let Scalar::Bool(value) = scalar {
        return Some(KeyValue::Bool(*value));
    }
    key_of(col.ty.item().key_type()?, scalar)
}

fn key_of(key_type: KeyType, s: &Scalar) -> Option<KeyValue> {
    match (key_type, s) {
        (KeyType::U32, Scalar::U(v)) => u32::try_from(*v).ok().map(KeyValue::U32),
        (KeyType::I32, Scalar::I(v)) => i32::try_from(*v).ok().map(KeyValue::I32),
        (KeyType::U64, Scalar::U(v)) => Some(KeyValue::U64(*v)),
        (KeyType::String, Scalar::Str(s)) => Some(KeyValue::Str(s.to_string())),
        _ => None,
    }
}

impl<L: Clone> TableBuilder<L> {
    /// A builder for a table of this schema.
    #[must_use]
    pub fn new(schema: &Schema) -> Self {
        TableBuilder {
            schema: schema.clone(),
            name: None,
            rows: Vec::new(),
            keys: HashMap::new(),
            errors: Vec::new(),
            pushed: 0,
        }
    }

    /// Sets the table's own name, so that `ref` columns naming this table are checked against its rows.
    #[must_use]
    pub fn with_name(mut self, name: &str) -> Self {
        self.name = Some(name.to_owned());
        self
    }

    /// The schema.
    #[must_use]
    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// Checks a row and adds it. Returns whether the row was accepted; the errors of a rejected row are kept
    /// and returned by [`finish`](Self::finish) (and visible through [`errors`](Self::errors)).
    pub fn push_row(&mut self, row: RowInput<L>) -> bool {
        let index = self.pushed;
        self.pushed += 1;
        let ncols = self.schema.columns().len();
        let mut cells: Vec<Option<Cell>> = vec![None; ncols];
        let mut given = vec![false; ncols];
        let mut cell_locations: Vec<Option<L>> = vec![None; ncols];
        let mut errors = Vec::new();
        let err = |column: Option<&str>, loc: Option<L>, kind: RowErrorKind| RowError {
            row: index,
            row_location: row.location.clone(),
            column: column.map(str::to_owned),
            cell_location: loc,
            related_location: None,
            kind,
        };

        for cell in &row.cells {
            let Some(ci) = self.schema.column_index(&cell.column) else {
                errors.push(err(
                    Some(&cell.column),
                    cell.location.clone(),
                    RowErrorKind::UnknownColumn,
                ));
                continue;
            };
            let (Some(slot), Some(seen), Some(col), Some(loc)) = (
                cells.get_mut(ci),
                given.get_mut(ci),
                self.schema.columns().get(ci),
                cell_locations.get_mut(ci),
            ) else {
                continue;
            };
            if *seen {
                errors.push(err(
                    Some(&cell.column),
                    cell.location.clone(),
                    RowErrorKind::DuplicateColumn,
                ));
                continue;
            }
            *seen = true;
            loc.clone_from(&cell.location);
            match normalize_cell(&col.ty, col.nullable, &cell.value) {
                Ok(c) => *slot = Some(c),
                Err(e) => errors.push(err(
                    Some(&cell.column),
                    cell.location.clone(),
                    RowErrorKind::Value(e),
                )),
            }
        }

        for (ci, col) in self.schema.columns().iter().enumerate() {
            if given.get(ci).copied().unwrap_or(true) {
                continue;
            }
            let value = match self.schema.default_cell(ci) {
                Some(d) => Some(d.clone()),
                None if col.nullable => Some(Cell::Null),
                None => {
                    errors.push(err(Some(&col.name), None, RowErrorKind::MissingRequired));
                    None
                }
            };
            if let Some(slot) = cells.get_mut(ci) {
                *slot = value;
            }
        }

        let key_index = self.schema.key_index();
        let mut parts = self
            .schema
            .key_indices()
            .iter()
            .map(|&index| key_cell(self.schema.columns().get(index)?, cells.get(index)?.as_ref()?));
        let key = if self.schema.key_indices().len() == 1 {
            parts.next().flatten()
        } else {
            parts.collect::<Option<Vec<_>>>().map(KeyValue::Tuple)
        };
        if let Some(key) = &key {
            if let Some((first_row, first_loc)) = self.keys.get(key) {
                let mut e = err(
                    Some(&self.schema.key_column().name),
                    cell_locations.get(key_index).cloned().flatten(),
                    RowErrorKind::DuplicateKey {
                        key: key.clone(),
                        first_row: *first_row,
                    },
                );
                e.related_location = Some(first_loc.clone());
                errors.push(e);
            } else {
                self.keys.insert(key.clone(), (index, row.location.clone()));
            }
        }

        if !errors.is_empty() {
            self.errors.append(&mut errors);
            return false;
        }
        let (Some(key), Some(cells)) = (key, cells.into_iter().collect::<Option<Vec<Cell>>>()) else {
            return false;
        };
        self.rows.push(StoredRow {
            input_index: index,
            location: row.location,
            cell_locations,
            key,
            cells,
        });
        true
    }

    /// Errors found so far.
    #[must_use]
    pub fn errors(&self) -> &[RowError<L>] {
        &self.errors
    }

    /// Rows accepted so far.
    #[must_use]
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Checks unique sets and references, sorts rows by key and writes the compiled table. References to this table (see
    /// [`with_name`](Self::with_name)) are checked against its own keys; others go to `resolver`, and those it
    /// cannot answer are listed in [`BuiltTable::unchecked`].
    ///
    /// # Errors
    /// [`BuildError::Rows`] with every row error, in row order, if any row failed.
    pub fn finish<R: RefResolver + ?Sized>(self, resolver: &R) -> Result<BuiltTable<L>, BuildError<L>> {
        self.finish_with_limit(resolver, usize::MAX)
    }

    pub(crate) fn finish_with_limit<R: RefResolver + ?Sized>(
        mut self,
        resolver: &R,
        max_output_bytes: usize,
    ) -> Result<BuiltTable<L>, BuildError<L>> {
        for set in self.schema.unique_sets() {
            let indices: Vec<_> = set
                .iter()
                .filter_map(|name| self.schema.column_index(name))
                .collect();
            let Some(&first_index) = indices.first() else {
                continue;
            };
            let mut seen = HashMap::new();
            for row in &self.rows {
                let tuple: [Option<FiniteCell<'_>>; 4] = std::array::from_fn(|part| {
                    indices
                        .get(part)
                        .and_then(|&index| row.cells.get(index))
                        .map(FiniteCell)
                });
                if tuple.iter().flatten().any(|cell| matches!(cell.0, Cell::Null)) {
                    continue;
                }
                match seen.entry(tuple) {
                    Entry::Vacant(entry) => {
                        entry.insert(row);
                    }
                    Entry::Occupied(entry) => {
                        let first = *entry.get();
                        self.errors.push(RowError {
                            row: row.input_index,
                            row_location: row.location.clone(),
                            column: set.first().cloned(),
                            cell_location: row.cell_locations.get(first_index).cloned().flatten(),
                            related_location: Some(first.location.clone()),
                            kind: RowErrorKind::DuplicateUnique {
                                columns: set.clone(),
                                first_row: first.input_index,
                            },
                        });
                    }
                }
            }
        }
        let mut unchecked = Vec::new();
        for reference in self.schema.references() {
            let indices: Vec<_> = reference
                .columns
                .iter()
                .filter_map(|name| self.schema.column_index(name))
                .collect();
            let (Some(&first), Some(column)) = (indices.first(), reference.columns.first()) else {
                continue;
            };
            let table = &reference.table;
            for row in &self.rows {
                let Some(parts) = indices
                    .iter()
                    .map(|&index| key_cell(self.schema.columns().get(index)?, row.cells.get(index)?))
                    .collect::<Option<Vec<_>>>()
                else {
                    continue;
                };
                let key = KeyValue::Tuple(parts);
                let found = if self.name.as_deref() == Some(table.as_str()) {
                    if self.keys.contains_key(&key) {
                        Lookup::Found
                    } else {
                        Lookup::Missing
                    }
                } else {
                    resolver.table_key(table, key.as_key_ref())
                };
                let cell_location = row.cell_locations.get(first).cloned().flatten();
                match found {
                    Lookup::Found => {}
                    Lookup::Missing => self.errors.push(RowError {
                        row: row.input_index,
                        row_location: row.location.clone(),
                        column: Some(column.clone()),
                        cell_location,
                        related_location: None,
                        kind: RowErrorKind::MissingRef {
                            table: table.clone(),
                            key,
                            item: None,
                        },
                    }),
                    Lookup::Unknown => unchecked.push(UncheckedRef {
                        row: row.input_index,
                        location: cell_location.unwrap_or_else(|| row.location.clone()),
                        column: column.clone(),
                        item: None,
                        target: RefTarget::Key {
                            table: table.clone(),
                            key,
                        },
                    }),
                }
            }
        }
        let mut ref_columns = Vec::new();
        for (ci, col) in self.schema.columns().iter().enumerate() {
            let is_reference =
                |ty: &ScalarType| matches!(ty, ScalarType::Ref { .. } | ScalarType::Asset { .. });
            if is_reference(col.ty.item()) {
                ref_columns.push((ci, None, col.name.clone(), col.ty.item()));
            } else if let ScalarType::Record(fields) = col.ty.item() {
                for (index, field) in fields.iter().enumerate() {
                    if is_reference(field.ty.item()) {
                        ref_columns.push((
                            ci,
                            Some(index),
                            format!("{}.{}", col.name, field.name),
                            field.ty.item(),
                        ));
                    }
                }
            }
        }
        for row in &self.rows {
            for (ci, field, column, item_ty) in &ref_columns {
                let Some(cell) = row.cells.get(*ci) else { continue };
                let items = reference_items(cell, *field);
                let cell_loc = row.cell_locations.get(*ci).cloned().flatten();
                for (item, s) in items {
                    let problem = match item_ty {
                        ScalarType::Ref { table, key_type } => {
                            let Some(key) = key_of(*key_type, s) else { continue };
                            let found = if self.name.as_deref() == Some(table.as_str()) {
                                if self.keys.contains_key(&key) {
                                    Lookup::Found
                                } else {
                                    Lookup::Missing
                                }
                            } else {
                                resolver.table_key(table, key.as_key_ref())
                            };
                            match found {
                                Lookup::Found => None,
                                Lookup::Missing => Some(RowErrorKind::MissingRef {
                                    table: table.clone(),
                                    key,
                                    item,
                                }),
                                Lookup::Unknown => {
                                    unchecked.push(UncheckedRef {
                                        row: row.input_index,
                                        location: cell_loc.clone().unwrap_or_else(|| row.location.clone()),
                                        column: column.clone(),
                                        item,
                                        target: RefTarget::Key {
                                            table: table.clone(),
                                            key,
                                        },
                                    });
                                    None
                                }
                            }
                        }
                        ScalarType::Asset { kinds } => {
                            let Scalar::Str(id) = s else { continue };
                            match resolver.asset_kind(id) {
                                AssetLookup::Found { kind } => {
                                    if kinds.is_empty() || kinds.iter().any(|k| k == kind) {
                                        None
                                    } else {
                                        Some(RowErrorKind::AssetKindNotAllowed {
                                            asset: id.to_string(),
                                            kind: kind.to_owned(),
                                            allowed: kinds.clone(),
                                            item,
                                        })
                                    }
                                }
                                AssetLookup::Missing => Some(RowErrorKind::MissingAsset {
                                    asset: id.to_string(),
                                    item,
                                }),
                                AssetLookup::Unknown => {
                                    unchecked.push(UncheckedRef {
                                        row: row.input_index,
                                        location: cell_loc.clone().unwrap_or_else(|| row.location.clone()),
                                        column: column.clone(),
                                        item,
                                        target: RefTarget::Asset {
                                            id: id.to_string(),
                                            kinds: kinds.clone(),
                                        },
                                    });
                                    None
                                }
                            }
                        }
                        _ => None,
                    };
                    if let Some(kind) = problem {
                        self.errors.push(RowError {
                            row: row.input_index,
                            row_location: row.location.clone(),
                            column: Some(column.clone()),
                            cell_location: cell_loc.clone(),
                            related_location: None,
                            kind,
                        });
                    }
                }
            }
        }
        if !self.errors.is_empty() {
            self.errors.sort_by_key(|e| e.row);
            return Err(BuildError::Rows(self.errors));
        }
        self.rows.sort_by(|a, b| a.key.cmp(&b.key));
        let rows: Vec<&[Cell]> = self.rows.iter().map(|r| r.cells.as_slice()).collect();
        let bytes =
            write::write_table(&self.schema, &rows, max_output_bytes).map_err(BuildError::TooLarge)?;
        Ok(BuiltTable {
            bytes,
            rows: rows.len(),
            schema_hash: self.schema.hash(),
            unchecked,
        })
    }
}

/// Checks one value against a column of a schema, without building a table. Handy for tools and for the
/// source compilers to pre-check defaults.
///
/// # Errors
/// Why the value does not fit.
pub fn check_value(ty: &ColumnType, nullable: bool, value: &InputValue) -> Result<(), ValueError> {
    normalize_cell(ty, nullable, value).map(|_| ())
}

impl From<ValueErrorKind> for RowErrorKind {
    fn from(k: ValueErrorKind) -> Self {
        RowErrorKind::Value(ValueError::new(k))
    }
}
