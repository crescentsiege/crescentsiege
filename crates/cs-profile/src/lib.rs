//! The profile schema, loading and validation (normative crate, 02-architecture §5, 11-tables §2).
//!
//! A **profile** is the data that makes the engine a particular game. It lives in a content package under
//! the asset IDs `profile/...` (PKG-033). This crate defines:
//!
//! - [`ProfileSchema`]: the registry of every constant, feature switch and binding the engine reads, each
//!   with a dotted name, a [`ValueType`] with its range, a neutral default and a description (ARCH-040,
//!   ARCH-042). [`engine::profile_schema`] builds the complete engine registry, and [`ProfileSchema::dump`]
//!   prints its entries for documentation.
//! - [`engine::engine_tables`]: the tables and columns the engine reads (TBL-010), and [`EffectiveTables`]: those
//!   tables as the profile extends them, plus the tables the profile adds, with the schema hash every
//!   compiled table must match (TBL-011, TBL-012).
//! - [`rules::engine_rules`]: rule signatures and defaults. [`Profile::load_with_rule_exports`] validates
//!   names exported by a profile's sandboxed Luau chunks (ARCH-051, ARCH-054, ARCH-055).
//! - [`Profile::load`]: reads `profile/profile.toml`, the value files and the table schema files through a
//!   [`ProfileSource`], checks the profile API version ([`PROFILE_API`], ARCH-043), rejects unknown keys,
//!   wrong types and out-of-range values with messages naming the file and key (ARCH-040), and resolves
//!   every entry to the profile's value or its default (ARCH-041).
//!
//! The file layout is documented in `docs/formats/profile.md`. The public API and the file formats are a
//! format (ARCH-012): changes are recorded in `CHANGELOG.md` and, for profile files, bump [`PROFILE_API`].
//!
//! Must build without GPU, windowing or audio dependencies (ARCH-010). It does not depend on
//! `cs-pack-core`: asset IDs are plain strings checked against the PKG-010 syntax.
//!
//! Game-specific values do not belong here: the engine ships neutral defaults only, and engine code never
//! branches on a profile's name (ARCH-042). A behaviour a profile needs becomes a general engine feature with
//! a switch or parameter registered in the schema.
//!
//! ```
//! use cs_profile::{EngineTables, Entry, MemorySource, Profile, ProfileSchema, RegisterError, ValueType};
//!
//! // A custom registry for this example.
//! fn register(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
//!     schema.register(Entry::constant(
//!         "movement.walk_speed",
//!         ValueType::float(0.0, 50.0),
//!         2.0,
//!         "Walking speed in metres per second.",
//!     ))
//! }
//!
//! let schema = ProfileSchema::from_registrars(&[register]).unwrap();
//! let source = MemorySource::new()
//!     .with(
//!         "profile/profile.toml",
//!         "name = \"demo\"\nversion = \"1.0.0\"\nprofile_api = \"1.0\"\n[parts]\nvalues = [\"movement\"]\n",
//!     )
//!     .with("profile/movement.toml", "walk_speed = 99.0\n");
//! let error = Profile::load(&source, &schema, &EngineTables::new()).unwrap_err();
//! assert!(error.to_string().contains("profile/movement.toml: key `walk_speed`: 99.0 is out of range"));
//! ```

mod api;
pub mod engine;
mod error;
pub mod items;
mod load;
mod manifest;
pub mod rules;
mod schema;
pub mod settings_schema;
mod source;
mod tables;
pub use engine::terrain;
mod value;

pub use api::{ApiVersion, ApiVersionError, PROFILE_API};
pub use error::{LoadError, Problem, ProblemKind};
pub use load::{MAX_FILE_BYTES, Origin, PROFILE_PREFIX, Profile, RULES_PREFIX};
pub use manifest::{
    MANIFEST_ID, MAX_PROFILE_NAME_LEN, Manifest, Parts, is_valid_profile_name, is_valid_rule_name,
};
pub use schema::{
    Entry, EntryKind, MAX_DESCRIPTION_LEN, MAX_NAME_LEN, MAX_SEGMENT_LEN, ProfileSchema, RESERVED_GROUPS,
    RegisterError, Registrar, is_valid_entry_name, is_valid_segment, value_file,
};
pub use source::{FolderSource, MemorySource, ProfileSource, SourceError};
pub use tables::{
    COMPILED_TABLE_PREFIX, COMPILED_TABLE_SUFFIX, DeclareError, EffectiveTable, EffectiveTables,
    EngineTables, TABLE_SCHEMA_PREFIX, TABLE_SCHEMA_SUFFIX, TableOpenError, TableOrigin, TableRegistrar,
    TableSchemaError, compiled_table_id, schema_file_id,
};
pub use value::{
    MAX_ENUM_VALUES, MAX_LIST_ITEMS, MAX_STRING_LEN, ProfileValue, RecordField, ValueProblem, ValueType,
    format_duration, parse_duration,
};
