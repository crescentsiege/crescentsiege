//! Engine tables, profile table schemas and the effective schema of each table (TBL-010 to TBL-012).
//!
//! [`crate::engine::engine_tables`] declares the tables and columns the engine reads. A profile may add
//! columns to an engine table and may add whole tables, through schema files
//! `profile/tables/<name>.schema.toml`; it must not change the type of an engine column or remove one
//! (TBL-011). [`EffectiveTables`] holds the resulting schema of every table and opens compiled tables only if
//! they were built with that schema (TBL-012).

use std::collections::BTreeMap;

use cs_formats::table::{ColumnDef, Schema, SchemaError, SchemaHash, Table, TableError, ids};

use crate::source::{ProfileSource, SourceError};

/// Asset-ID prefix of profile table schema files.
pub const TABLE_SCHEMA_PREFIX: &str = "profile/tables/";
/// File-name suffix of table schema files.
pub const TABLE_SCHEMA_SUFFIX: &str = ".schema.toml";
/// Asset-ID prefix of compiled tables: table `items` is the asset `tables/items.cstbl`.
pub const COMPILED_TABLE_PREFIX: &str = "tables/";
/// Asset-ID suffix of compiled tables (spec#2 default).
pub const COMPILED_TABLE_SUFFIX: &str = ".cstbl";

/// The asset ID of a profile table schema file.
#[must_use]
pub fn schema_file_id(table: &str) -> String {
    format!("{TABLE_SCHEMA_PREFIX}{table}{TABLE_SCHEMA_SUFFIX}")
}

/// The asset ID of a compiled table.
#[must_use]
pub fn compiled_table_id(table: &str) -> String {
    format!("{COMPILED_TABLE_PREFIX}{table}{COMPILED_TABLE_SUFFIX}")
}

/// Why an engine table declaration was refused.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum DeclareError {
    /// The table name does not follow the asset-ID syntax.
    #[error("invalid table name `{0}`")]
    InvalidName(String),
    /// Two declarations of a table disagree about a column.
    #[error("engine table `{table}`: column `{column}` is declared twice with different definitions")]
    ColumnConflict {
        /// The table.
        table: String,
        /// The column.
        column: String,
    },
    /// Two declarations of a table name different key columns.
    #[error("engine table `{table}`: key column `{first}` and `{second}` both declared")]
    KeyConflict {
        /// The table.
        table: String,
        /// The key in the registry.
        first: String,
        /// The key of the new declaration.
        second: String,
    },
    /// The merged schema is invalid (for example, too many columns).
    #[error("engine table `{table}`: {error}")]
    Schema {
        /// The table.
        table: String,
        /// What is wrong.
        error: SchemaError,
    },
}

/// A function an engine crate exports to declare the tables and columns it reads.
pub type TableRegistrar = fn(&mut EngineTables) -> Result<(), DeclareError>;

/// The tables and columns the engine reads (TBL-010). The engine currently declares none.
#[derive(Debug, Clone, Default)]
pub struct EngineTables {
    tables: BTreeMap<String, Schema>,
}

impl EngineTables {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        EngineTables::default()
    }

    /// A registry with the declarations of every registrar, called in order.
    ///
    /// # Errors
    /// The first declaration error.
    pub fn from_registrars(registrars: &[TableRegistrar]) -> Result<Self, DeclareError> {
        let mut t = EngineTables::new();
        for r in registrars {
            r(&mut t)?;
        }
        Ok(t)
    }

    /// Declares a table, or more columns of a table already declared. Several crates may declare the same
    /// table: columns they share must be identical and the key must be the same column; new columns are
    /// appended in declaration order (column order is part of the schema hash, so registrars run in a fixed
    /// order).
    ///
    /// # Errors
    /// See [`DeclareError`].
    pub fn declare(&mut self, name: &str, schema: Schema) -> Result<(), DeclareError> {
        if !ids::is_valid_table_name(name) {
            return Err(DeclareError::InvalidName(name.to_owned()));
        }
        let Some(existing) = self.tables.get(name) else {
            self.tables.insert(name.to_owned(), schema);
            return Ok(());
        };
        let (first, second) = (key_names(existing), key_names(&schema));
        if first != second {
            return Err(DeclareError::KeyConflict {
                table: name.to_owned(),
                first: first.join(", "),
                second: second.join(", "),
            });
        }
        let mut columns: Vec<ColumnDef> = existing.columns().to_vec();
        for col in schema.columns() {
            match existing.column(&col.name) {
                Some(old) if old == col => {}
                Some(_) => {
                    return Err(DeclareError::ColumnConflict {
                        table: name.to_owned(),
                        column: col.name.clone(),
                    });
                }
                None => columns.push(col.clone()),
            }
        }
        let mut unique_sets = existing.unique_sets().to_vec();
        for set in schema.unique_sets() {
            if !unique_sets.contains(set) {
                unique_sets.push(set.clone());
            }
        }
        let mut references = existing.references().to_vec();
        for reference in schema.references() {
            if !references.contains(reference) {
                references.push(reference.clone());
            }
        }
        let compound = (first.len() > 1).then(|| first.into_iter().map(str::to_owned).collect());
        let merged =
            Schema::with_constraints(columns, compound, unique_sets, references).map_err(|error| {
                DeclareError::Schema {
                    table: name.to_owned(),
                    error,
                }
            })?;
        self.tables.insert(name.to_owned(), merged);
        Ok(())
    }

    /// The engine schema of a table.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Schema> {
        self.tables.get(name)
    }

    /// Every engine table, sorted by name.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Schema)> + '_ {
        self.tables.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// Number of engine tables.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tables.len()
    }

    /// Whether no tables are declared.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }
}

/// Why a profile table schema was refused.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum TableSchemaError {
    /// The schema file itself is invalid.
    #[error("{0}")]
    Schema(SchemaError),
    /// The profile schema leaves out an engine column (TBL-011).
    #[error("table `{table}`: engine column `{column}` is missing; a profile must not remove engine columns")]
    RemovedColumn {
        /// The table.
        table: String,
        /// The engine column.
        column: String,
    },
    /// The profile schema leaves out an engine unique set (TBL-011).
    #[error("table `{table}`: engine unique set ({}) is missing", columns.join(", "))]
    RemovedUniqueSet {
        /// The table.
        table: String,
        /// The columns in the set.
        columns: Vec<String>,
    },
    /// The profile schema changes the ordered engine key.
    #[error("table `{table}`: expected key columns ({columns}) in order")]
    ChangedKey { table: String, columns: String },
    /// The profile schema leaves out a built-in multi-column reference.
    #[error("table `{table}`: columns ({columns}) must reference `{target}`")]
    RemovedReference {
        table: String,
        columns: String,
        target: String,
    },
    /// The profile schema changes an engine column's type (TBL-011).
    #[error(
        "table `{table}`: engine column `{column}` has type {engine} in the engine and {profile} in the \
         profile; a profile must not change the type of an engine column"
    )]
    ChangedType {
        /// The table.
        table: String,
        /// The engine column.
        column: String,
        /// The engine's type, with attributes.
        engine: String,
        /// The profile's type, with attributes.
        profile: String,
    },
}

/// Where a table's effective schema comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TableOrigin {
    /// An engine table the profile does not extend.
    Engine,
    /// An engine table with profile columns added.
    Extended,
    /// A table only the profile defines.
    Profile,
}

/// One table's effective schema.
#[derive(Debug, Clone)]
pub struct EffectiveTable {
    /// The schema compiled tables must be built with.
    pub schema: Schema,
    /// Where it comes from.
    pub origin: TableOrigin,
}

/// Why a compiled table could not be opened.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum TableOpenError {
    /// Neither the engine nor the profile defines the table.
    #[error("table `{0}` is not defined by the engine or the profile")]
    UnknownTable(String),
    /// The compiled table could not be read.
    #[error("table `{table}`: {error}")]
    Source {
        /// The table.
        table: String,
        /// What went wrong.
        error: SourceError,
    },
    /// The compiled table is invalid, or was built with another schema than the effective one (TBL-012).
    #[error("table `{table}` (`{id}`): {error}")]
    Table {
        /// The table.
        table: String,
        /// Its asset ID.
        id: String,
        /// What is wrong; [`TableError::SchemaMismatch`] for a table built with another schema.
        error: Box<TableError>,
    },
    /// A compiled table breaks an engine invariant beyond its column schema.
    #[error("{0}")]
    InvalidRow(Box<crate::Problem>),
}

/// The effective schema of every table: engine tables, engine tables extended by the profile, and tables the
/// profile adds (TBL-010 to TBL-012).
#[derive(Debug, Clone, Default)]
pub struct EffectiveTables {
    tables: BTreeMap<String, EffectiveTable>,
}

impl EffectiveTables {
    /// Combines the engine tables with the profile's table schemas, keyed by table name.
    ///
    /// A profile schema for an engine table is the table's full schema: it must keep every engine column
    /// with the same type (including attributes such as bounds, enum names and `max_len`), the same key flag
    /// and the same nullability. It may add columns anywhere, change an engine column's default, and reorder
    /// columns. The profile schema is then the effective schema.
    ///
    /// # Errors
    /// Every refused profile schema, with its table name.
    pub fn build(
        engine: &EngineTables,
        profile: BTreeMap<String, Schema>,
    ) -> Result<EffectiveTables, Vec<(String, TableSchemaError)>> {
        let mut tables: BTreeMap<String, EffectiveTable> = engine
            .iter()
            .map(|(name, schema)| {
                (
                    name.to_owned(),
                    EffectiveTable {
                        schema: schema.clone(),
                        origin: TableOrigin::Engine,
                    },
                )
            })
            .collect();
        let mut errors = Vec::new();
        for (name, schema) in profile {
            match engine.get(&name) {
                None => {
                    tables.insert(
                        name,
                        EffectiveTable {
                            schema,
                            origin: TableOrigin::Profile,
                        },
                    );
                }
                Some(base) => {
                    let found = check_extension(&name, base, &schema);
                    if found.is_empty() {
                        tables.insert(
                            name,
                            EffectiveTable {
                                schema,
                                origin: TableOrigin::Extended,
                            },
                        );
                    } else {
                        errors.extend(found.into_iter().map(|e| (name.clone(), e)));
                    }
                }
            }
        }
        if errors.is_empty() {
            Ok(EffectiveTables { tables })
        } else {
            Err(errors)
        }
    }

    /// The effective tables with no profile: the engine tables as declared.
    #[must_use]
    pub fn engine_only(engine: &EngineTables) -> EffectiveTables {
        EffectiveTables::build(engine, BTreeMap::new()).unwrap_or_default()
    }

    /// One table.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&EffectiveTable> {
        self.tables.get(name)
    }

    /// A table's effective schema.
    #[must_use]
    pub fn schema(&self, name: &str) -> Option<&Schema> {
        self.tables.get(name).map(|t| &t.schema)
    }

    /// A table's effective schema hash (TBL-012).
    #[must_use]
    pub fn hash(&self, name: &str) -> Option<SchemaHash> {
        self.schema(name).map(Schema::hash)
    }

    /// Every table, sorted by name.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &EffectiveTable)> + '_ {
        self.tables.iter().map(|(k, v)| (k.as_str(), v))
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

    /// Opens a compiled table, refusing one built with another schema than the table's effective schema
    /// (TBL-012).
    ///
    /// # Errors
    /// [`TableOpenError::UnknownTable`], [`TableOpenError::Table`] for an invalid file or schema-hash
    /// mismatch, or [`TableOpenError::InvalidRow`] for a row that breaks an engine invariant.
    pub fn open(&self, name: &str, bytes: &[u8]) -> Result<Table, TableOpenError> {
        let schema = self
            .schema(name)
            .ok_or_else(|| TableOpenError::UnknownTable(name.to_owned()))?;
        let table = Table::from_bytes_expecting(bytes, schema).map_err(|error| TableOpenError::Table {
            table: name.to_owned(),
            id: compiled_table_id(name),
            error: Box::new(error),
        })?;
        crate::engine::server::validate_table(name, &table).map_err(TableOpenError::InvalidRow)?;
        crate::engine::c6_client::validate(&compiled_table_id(name), name, &table)
            .map_err(TableOpenError::InvalidRow)?;
        if name == crate::engine::item_server::SERVICE_RECIPES {
            crate::engine::item_server::validate_recipe_table(self, &table)
                .map_err(TableOpenError::InvalidRow)?;
        }
        crate::engine::merchant_tables::validate(name, &table).map_err(TableOpenError::InvalidRow)?;
        crate::engine::companion_tables::validate(
            self,
            &compiled_table_id(name),
            name,
            &table,
            &Default::default(),
            |_, _| None,
        )
        .map_err(TableOpenError::InvalidRow)?;
        Ok(table)
    }

    /// Reads the compiled table `tables/<name>` from a source and opens it like [`open`](Self::open).
    ///
    /// # Errors
    /// As [`open`](Self::open), plus [`TableOpenError::Source`].
    pub fn open_from(&self, source: &dyn ProfileSource, name: &str) -> Result<Table, TableOpenError> {
        if self.schema(name).is_none() {
            return Err(TableOpenError::UnknownTable(name.to_owned()));
        }
        let bytes = source
            .read(
                &compiled_table_id(name),
                cs_formats::table::DEFAULT_MAX_TABLE_BYTES,
            )
            .map_err(|error| TableOpenError::Source {
                table: name.to_owned(),
                error,
            })?;
        self.open(name, &bytes)
    }
}

fn key_names(schema: &Schema) -> Vec<&str> {
    schema
        .key_indices()
        .iter()
        .filter_map(|&index| schema.columns().get(index))
        .map(|column| column.name.as_str())
        .collect()
}

fn check_extension(table: &str, engine: &Schema, profile: &Schema) -> Vec<TableSchemaError> {
    let mut out = Vec::new();
    if key_names(engine) != key_names(profile) {
        out.push(TableSchemaError::ChangedKey {
            table: table.into(),
            columns: key_names(engine).join(", "),
        });
    }
    for reference in engine.references() {
        if !profile.references().contains(reference) {
            out.push(TableSchemaError::RemovedReference {
                table: table.into(),
                columns: reference.columns.join(", "),
                target: reference.table.clone(),
            });
        }
    }
    for col in engine.columns() {
        match profile.column(&col.name) {
            None => out.push(TableSchemaError::RemovedColumn {
                table: table.to_owned(),
                column: col.name.clone(),
            }),
            Some(p) if p.ty != col.ty || p.key != col.key || p.nullable != col.nullable => {
                out.push(TableSchemaError::ChangedType {
                    table: table.to_owned(),
                    column: col.name.clone(),
                    engine: describe(col, p),
                    profile: describe(p, col),
                });
            }
            Some(_) => {}
        }
    }
    for set in engine.unique_sets() {
        if !profile.unique_sets().contains(set) {
            out.push(TableSchemaError::RemovedUniqueSet {
                table: table.to_owned(),
                columns: set.clone(),
            });
        }
    }
    out
}

/// A column's type for a message. When both types print the same (they differ only in attributes such as
/// bounds or enum names), the attributes are shown too.
fn describe(col: &ColumnDef, other: &ColumnDef) -> String {
    let mut s = if col.ty.to_string() == other.ty.to_string() {
        format!("`{}` ({:?})", col.ty, col.ty.item())
    } else {
        format!("`{}`", col.ty)
    };
    if col.key {
        s.push_str(", key");
    }
    if col.nullable {
        s.push_str(", nullable");
    }
    s
}
