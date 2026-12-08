//! Table sources (TBL-020 to TBL-022): compiles `tables/<name>.toml` or `tables/<name>.csv`, checked against
//! `tables/<name>.schema.toml`, to the compiled table form through [`TableBuilder`]. Both forms of the same
//! rows give identical bytes (TBL-032). Every error found is reported with file, line and column.
//!
//! The source forms are documented in `docs/formats/table-sources.md`.

mod csv_rows;
mod pos;
mod text;
mod toml_rows;

use std::collections::{HashMap, HashSet};
use std::fmt;

pub use pos::SourceLoc;
pub use text::{FLAG_SEPARATOR, ITEM_ESCAPE, ITEM_SEPARATOR};

use pos::LineIndex;

use super::builder::{BuildError, RefResolver, RefTarget, RowErrorKind, RowInput, TableBuilder};
use super::layout::DEFAULT_MAX_TABLE_BYTES;
use super::schema::{Schema, SchemaHash};

/// The UTF-8 byte-order mark, which CSV sources must not start with (TBL-021).
const BOM: &[u8] = b"\xEF\xBB\xBF";

/// The two source forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceFormat {
    /// `tables/<name>.toml` (TBL-020).
    Toml,
    /// `tables/<name>.csv` (TBL-021).
    Csv,
}

impl SourceFormat {
    /// The form a path's extension names (`.toml` or `.csv`). Schema files (`.schema.toml`) are not sources.
    #[must_use]
    pub fn from_path(path: &str) -> Option<SourceFormat> {
        if path.ends_with(".schema.toml") {
            None
        } else if path.ends_with(".toml") {
            Some(SourceFormat::Toml)
        } else if path.ends_with(".csv") {
            Some(SourceFormat::Csv)
        } else {
            None
        }
    }
}

/// Options for compiling a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceOptions {
    /// Largest schema or source file accepted, in bytes; larger files are refused before parsing.
    pub max_bytes: usize,
    /// The table's name, for checking `ref` columns that point at the table itself. Default: derived from
    /// the source path (`tables/zones/a.csv` → `zones/a`).
    pub table_name: Option<String>,
}

impl Default for SourceOptions {
    fn default() -> Self {
        SourceOptions {
            max_bytes: DEFAULT_MAX_TABLE_BYTES,
            table_name: None,
        }
    }
}

/// One problem in a schema or source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceError {
    /// The file, as the caller named it.
    pub file: String,
    /// Where in the file; `None` for problems of the file as a whole (for example a schema check that has
    /// no single position).
    pub location: Option<SourceLoc>,
    /// The table column concerned, if any.
    pub column_name: Option<String>,
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.file)?;
        if let Some(l) = self.location {
            write!(f, ":{}:{}", l.line, l.column)?;
        }
        if let Some(c) = &self.column_name {
            write!(f, ": column \"{c}\"")?;
        }
        write!(f, ": {}", self.message)
    }
}

impl std::error::Error for SourceError {}

/// A reference the resolver could not check, with its place in the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncheckedSourceRef {
    /// The source file.
    pub file: String,
    /// The cell's position.
    pub location: SourceLoc,
    /// The column.
    pub column_name: String,
    /// The item, for arrays and lists.
    pub item: Option<usize>,
    /// What is referenced.
    pub target: RefTarget,
}

/// A compiled source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledSource {
    /// The compiled table (TBL-030).
    pub bytes: Vec<u8>,
    /// Number of rows.
    pub rows: usize,
    /// Hash of the schema the table was built with.
    pub schema_hash: SchemaHash,
    /// References the resolver could not check (for example to tables in other packages).
    pub unchecked: Vec<UncheckedSourceRef>,
}

/// An error without its file name yet.
#[derive(Debug, Clone)]
pub(crate) struct Diag {
    location: Option<SourceLoc>,
    column: Option<String>,
    message: String,
}

impl Diag {
    pub(crate) fn at(location: SourceLoc, column: Option<&str>, message: String) -> Self {
        Diag {
            location: Some(location),
            column: column.map(str::to_owned),
            message,
        }
    }

    fn into_error(self, file: &str) -> SourceError {
        SourceError {
            file: file.to_owned(),
            location: self.location,
            column_name: self.column,
            message: self.message,
        }
    }
}

/// What a reader knows about a row beyond its cells.
#[derive(Debug, Default)]
pub(crate) struct RowMeta {
    /// Position of every column the row names: the key (TOML) or cell (CSV, including empty cells).
    cells: HashMap<String, SourceLoc>,
    /// Columns whose text could not be parsed (already reported).
    failed: HashSet<String>,
}

#[derive(Debug)]
pub(crate) struct ParsedRow {
    input: RowInput<SourceLoc>,
    meta: RowMeta,
}

fn file_error(file: &str, location: Option<SourceLoc>, message: String) -> Vec<SourceError> {
    vec![SourceError {
        file: file.to_owned(),
        location,
        column_name: None,
        message,
    }]
}

/// Checks size, UTF-8 and NUL bytes, returning the text.
fn checked_text<'a>(file: &str, bytes: &'a [u8], opts: &SourceOptions) -> Result<&'a str, Vec<SourceError>> {
    if bytes.len() > opts.max_bytes {
        return Err(file_error(
            file,
            None,
            format!("file is {} bytes; the limit is {}", bytes.len(), opts.max_bytes),
        ));
    }
    let text = match std::str::from_utf8(bytes) {
        Ok(t) => t,
        Err(e) => {
            let at = e.valid_up_to();
            let loc = LineIndex::new(bytes.get(..at).unwrap_or_default()).loc(at);
            return Err(file_error(file, Some(loc), "invalid UTF-8".to_owned()));
        }
    };
    if let Some(at) = bytes.iter().position(|b| *b == 0) {
        return Err(file_error(
            file,
            Some(LineIndex::new(bytes).loc(at)),
            "NUL byte".to_owned(),
        ));
    }
    Ok(text)
}

/// Reads a schema file (`tables/<name>.schema.toml`), with the same size and encoding checks as sources.
///
/// # Errors
/// The problems found; TOML syntax errors carry a position.
pub fn read_schema(file: &str, bytes: &[u8], opts: &SourceOptions) -> Result<Schema, Vec<SourceError>> {
    let text = checked_text(file, bytes, opts)?;
    if let Err(e) = toml::de::DeTable::parse(text) {
        let loc = LineIndex::new(bytes).loc(e.span().map_or(0, |s| s.start));
        return Err(file_error(
            file,
            Some(loc),
            format!("invalid TOML: {}", e.message()),
        ));
    }
    Schema::from_toml(text).map_err(|e| file_error(file, None, e.to_string()))
}

/// The table name a source path implies: the path after the last `tables/`, without its extension.
fn table_name_of(path: &str) -> String {
    let path = path.replace('\\', "/");
    let after = path.rsplit_once("tables/").map_or_else(
        || path.rsplit_once('/').map_or(path.as_str(), |(_, f)| f),
        |(_, r)| r,
    );
    after.rsplit_once('.').map_or(after, |(stem, _)| stem).to_owned()
}

/// Compiles a schema file and a source file (TOML or CSV, by extension) to a compiled table.
///
/// `schema_file` and `source_file` are the paths used in messages; the bytes are the contents. References to
/// other tables and assets go to `resolver`; those it cannot answer are returned in
/// [`CompiledSource::unchecked`].
///
/// # Errors
/// Every problem found, sorted by position, each with file, line, column, column name and message.
pub fn compile<R: RefResolver + ?Sized>(
    schema_file: &str,
    schema_bytes: &[u8],
    source_file: &str,
    source_bytes: &[u8],
    resolver: &R,
    opts: &SourceOptions,
) -> Result<CompiledSource, Vec<SourceError>> {
    let schema = read_schema(schema_file, schema_bytes, opts)?;
    compile_with_schema(&schema, source_file, source_bytes, resolver, opts)
}

/// Compiles a source file against an already-read schema. See [`compile`].
///
/// # Errors
/// Every problem found, sorted by position.
pub fn compile_with_schema<R: RefResolver + ?Sized>(
    schema: &Schema,
    file: &str,
    bytes: &[u8],
    resolver: &R,
    opts: &SourceOptions,
) -> Result<CompiledSource, Vec<SourceError>> {
    let format = SourceFormat::from_path(file).ok_or_else(|| {
        file_error(
            file,
            None,
            "not a table source: the file name must end in .toml or .csv".to_owned(),
        )
    })?;
    compile_format(schema, file, bytes, format, resolver, opts)
}

/// Compiles a source of a given form, whatever its file name. See [`compile`].
///
/// # Errors
/// Every problem found, sorted by position.
pub fn compile_format<R: RefResolver + ?Sized>(
    schema: &Schema,
    file: &str,
    bytes: &[u8],
    format: SourceFormat,
    resolver: &R,
    opts: &SourceOptions,
) -> Result<CompiledSource, Vec<SourceError>> {
    compile_format_with_limit(schema, file, bytes, format, resolver, opts, usize::MAX)
}

/// Compiles as in [`compile_format`], enforcing an additional byte limit before allocating the output.
///
/// # Errors
/// The same source errors as [`compile_format`], or an error naming an oversized compiled table.
pub fn compile_format_with_limit<R: RefResolver + ?Sized>(
    schema: &Schema,
    file: &str,
    bytes: &[u8],
    format: SourceFormat,
    resolver: &R,
    opts: &SourceOptions,
    max_output_bytes: usize,
) -> Result<CompiledSource, Vec<SourceError>> {
    if format == SourceFormat::Csv && bytes.starts_with(BOM) {
        return Err(file_error(
            file,
            Some(SourceLoc::new(1, 1)),
            "byte-order mark: CSV sources are UTF-8 without a BOM".to_owned(),
        ));
    }
    let text = checked_text(file, bytes, opts)?;
    let idx = LineIndex::new(bytes);
    let (rows, mut diags) = match format {
        SourceFormat::Toml => toml_rows::read_rows(text, &idx),
        SourceFormat::Csv => csv_rows::read_rows(schema, text, &idx),
    };

    let name = opts.table_name.clone().unwrap_or_else(|| table_name_of(file));
    let mut builder = TableBuilder::<SourceLoc>::new(schema).with_name(&name);
    let mut metas = Vec::with_capacity(rows.len());
    for row in rows {
        builder.push_row(row.input);
        metas.push(row.meta);
    }
    let result = builder.finish_with_limit(resolver, max_output_bytes);

    let built = match result {
        Ok(b) => Some(b),
        Err(BuildError::Rows(errors)) => {
            for e in errors {
                let meta = metas.get(e.row);
                if let (Some(m), Some(c)) = (meta, &e.column)
                    && m.failed.contains(c)
                {
                    continue; // the cell's text error is already reported
                }
                let named = |c: &Option<String>| -> Option<SourceLoc> {
                    let c = c.as_ref()?;
                    meta?.cells.get(c).copied()
                };
                let location = match e.kind {
                    RowErrorKind::UnknownColumn | RowErrorKind::MissingRequired => {
                        named(&e.column).or(e.cell_location).unwrap_or(e.row_location)
                    }
                    _ => {
                        let field = e.column.as_ref().filter(|name| name.contains('.'));
                        field
                            .and_then(|name| meta?.cells.get(name).copied())
                            .unwrap_or(*e.location())
                    }
                };
                let message = match &e.kind {
                    RowErrorKind::DuplicateKey { key, .. } => match e.related_location {
                        Some(first) => format!("duplicate key {key} (first used at {first})"),
                        None => format!("duplicate key {key}"),
                    },
                    k => k.to_string(),
                };
                diags.push(Diag {
                    location: Some(location),
                    column: e.column,
                    message,
                });
            }
            None
        }
        Err(BuildError::TooLarge(m)) => {
            diags.push(Diag {
                location: None,
                column: None,
                message: format!("table too large: {m}"),
            });
            None
        }
    };

    if !diags.is_empty() {
        let mut errors: Vec<SourceError> = diags.into_iter().map(|d| d.into_error(file)).collect();
        errors.sort_by_key(|e| e.location);
        return Err(errors);
    }
    let Some(built) = built else {
        return Err(file_error(
            file,
            None,
            "internal error: no table built".to_owned(),
        ));
    };
    let unchecked = built
        .unchecked()
        .iter()
        .map(|u| UncheckedSourceRef {
            file: file.to_owned(),
            location: if u.column.contains('.') {
                metas
                    .get(u.row)
                    .and_then(|meta| meta.cells.get(&u.column))
                    .copied()
                    .unwrap_or(u.location)
            } else {
                u.location
            },
            column_name: u.column.clone(),
            item: u.item,
            target: u.target.clone(),
        })
        .collect();
    Ok(CompiledSource {
        rows: built.row_count(),
        schema_hash: built.schema_hash(),
        unchecked,
        bytes: built.into_bytes(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_formats() {
        assert_eq!(table_name_of("tables/items.csv"), "items");
        assert_eq!(table_name_of("pkg/tables/zones/a.toml"), "zones/a");
        assert_eq!(table_name_of("x\\tables\\b.csv"), "b");
        assert_eq!(table_name_of("items.csv"), "items");
        assert_eq!(table_name_of("dir/items.csv"), "items");
        assert_eq!(SourceFormat::from_path("tables/a.toml"), Some(SourceFormat::Toml));
        assert_eq!(SourceFormat::from_path("tables/a.csv"), Some(SourceFormat::Csv));
        assert_eq!(SourceFormat::from_path("tables/a.schema.toml"), None);
        assert_eq!(SourceFormat::from_path("tables/a.txt"), None);
    }
}
