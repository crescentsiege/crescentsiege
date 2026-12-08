//! T-TBL-02, non-script half (TBL-010 to TBL-012): a profile adds a column to an engine table and adds a whole
//! table; tables compiled with the effective schemas are read by column name; a profile that changes an
//! engine column's type, or removes one, is refused; a table compiled against an old schema is refused at
//! load. (Rule scripts reading the columns: deferred, spec#5.)

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::collections::BTreeMap;

use common::manifest;
use cs_formats::table::{
    ColumnDef, ColumnType, FloatType, IntType, NoResolver, RowInput, ScalarType, Schema, TableBuilder,
    TableError, Value,
};
use cs_profile::{
    DeclareError, EffectiveTables, EngineTables, MemorySource, Profile, ProfileSchema, TableOpenError,
    TableOrigin, TableSchemaError,
};

/// The engine's declaration of `items` (test data: the engine declares no tables yet).
fn engine_items() -> Schema {
    Schema::new(vec![
        ColumnDef::scalar("id", ScalarType::int(IntType::U32)).key(),
        ColumnDef::scalar("name", ScalarType::String { max_len: 64 }),
        ColumnDef::scalar(
            "weight",
            ScalarType::Float {
                ty: FloatType::F32,
                min: Some(0.0),
                max: None,
            },
        ),
    ])
    .unwrap()
}

fn engine_tables() -> EngineTables {
    let mut t = EngineTables::new();
    t.declare("items", engine_items()).unwrap();
    t
}

/// The profile's `items`: the engine columns plus `glow`.
const ITEMS_EXTENDED: &str = r#"
[[column]]
name = "id"
type = "u32"
key = true

[[column]]
name = "name"
type = "string"
max_len = 64

[[column]]
name = "weight"
type = "f32"
min = 0

[[column]]
name = "glow"
type = "bool"
default = false
"#;

/// A table only the profile defines.
const MOUNTS: &str = r#"
[[column]]
name = "id"
type = "u32"
key = true

[[column]]
name = "speed"
type = "f32"
min = 0
max = 50

[[column]]
name = "gait"
type = "enum"
values = ["walk", "trot", "gallop"]
"#;

fn profile_source(items: &str) -> MemorySource {
    MemorySource::new()
        .with("profile/profile.toml", manifest("1.0", &[], &["items", "mounts"]))
        .with("profile/tables/items.schema.toml", items)
        .with("profile/tables/mounts.schema.toml", MOUNTS)
}

fn load(src: &MemorySource) -> Result<Profile, cs_profile::LoadError> {
    Profile::load(src, &ProfileSchema::new(), &engine_tables())
}

fn build_items(schema: &Schema) -> Vec<u8> {
    let mut b = TableBuilder::new(schema);
    let mut row = RowInput::new(())
        .with("id", 7u32)
        .with("name", "lamp")
        .with("weight", 1.5f64);
    if schema.column("glow").is_some() {
        row = row.with("glow", true);
    }
    assert!(b.push_row(row));
    assert!(
        b.push_row(
            RowInput::new(())
                .with("id", 3u32)
                .with("name", "rock")
                .with("weight", 9)
        )
    );
    b.finish(&NoResolver).unwrap().into_bytes()
}

#[test]
fn t_tbl_02_profile_adds_a_column_and_a_table() {
    let src = profile_source(ITEMS_EXTENDED);
    let profile = load(&src).unwrap();
    let tables = profile.tables();
    assert_eq!(tables.len(), 2);
    assert_eq!(tables.get("items").unwrap().origin, TableOrigin::Extended);
    assert_eq!(tables.get("mounts").unwrap().origin, TableOrigin::Profile);
    // The effective schema of `items` is the extended one, with its own hash (TBL-012).
    let items_schema = tables.schema("items").unwrap();
    assert!(items_schema.column("glow").is_some());
    assert_ne!(tables.hash("items").unwrap(), engine_items().hash());

    // Compile `items` with the effective schema and read the added column by name.
    let bytes = build_items(items_schema);
    let items = tables.open("items", &bytes).unwrap();
    let lamp = items.get(7u32).unwrap();
    assert_eq!(lamp.get("glow"), Some(Value::Bool(true)));
    assert_eq!(lamp.get("name"), Some(Value::Str("lamp")));
    assert_eq!(items.get(3u32).unwrap().get("glow"), Some(Value::Bool(false)));

    // Compile the added table and read its columns by name.
    let mounts_schema = tables.schema("mounts").unwrap();
    let mut b = TableBuilder::new(mounts_schema);
    assert!(
        b.push_row(
            RowInput::new(())
                .with("id", 1u32)
                .with("speed", 12.5)
                .with("gait", "trot")
        )
    );
    let bytes = b.finish(&NoResolver).unwrap().into_bytes();
    let mounts = tables.open("mounts", &bytes).unwrap();
    let row = mounts.get(1u32).unwrap();
    assert_eq!(row.get("speed"), Some(Value::F32(12.5)));
    assert_eq!(
        row.get("gait"),
        Some(Value::Enum {
            index: 1,
            name: "trot"
        })
    );

    // The same through the source: compiled tables are the assets `tables/<name>`.
    let src = src.with("tables/mounts.cstbl", bytes);
    let mounts = tables.open_from(&src, "mounts").unwrap();
    assert_eq!(mounts.len(), 1);
    assert!(matches!(
        tables.open_from(&src, "items"),
        Err(TableOpenError::Source { .. })
    ));
    assert!(matches!(
        tables.open_from(&src, "nope"),
        Err(TableOpenError::UnknownTable(_))
    ));
}

#[test]
fn t_tbl_02_changing_an_engine_column_type_is_refused() {
    let cases = [
        // Another base type.
        ITEMS_EXTENDED.replace("type = \"f32\"\nmin = 0", "type = \"f64\"\nmin = 0"),
        // The same base type with other attributes.
        ITEMS_EXTENDED.replace("max_len = 64", "max_len = 65"),
        ITEMS_EXTENDED.replace("type = \"f32\"\nmin = 0", "type = \"f32\""),
        // Nullability.
        ITEMS_EXTENDED.replace("max_len = 64", "max_len = 64\nnullable = true"),
        // A list of the type.
        ITEMS_EXTENDED.replace("type = \"string\"", "type = \"list<string>\""),
    ];
    for items in cases {
        let e = load(&profile_source(&items)).unwrap_err();
        let msg = e.to_string();
        assert!(msg.contains("profile/tables/items.schema.toml"), "{msg}");
        assert!(msg.contains("must not change the type"), "{msg}");
        assert!(matches!(
            &e.problems[0].kind,
            cs_profile::ProblemKind::TableSchema(TableSchemaError::ChangedType { .. })
        ));
    }
    // The key moved to another column.
    let items = ITEMS_EXTENDED
        .replace("type = \"u32\"\nkey = true", "type = \"u32\"")
        .replace(
            "name = \"glow\"\ntype = \"bool\"\ndefault = false",
            "name = \"glow\"\ntype = \"u32\"\nkey = true",
        );
    let msg = load(&profile_source(&items)).unwrap_err().to_string();
    assert!(msg.contains("engine column `id`"), "{msg}");
}

#[test]
fn t_tbl_02_removing_an_engine_column_is_refused() {
    let items = ITEMS_EXTENDED.replace("[[column]]\nname = \"weight\"\ntype = \"f32\"\nmin = 0\n", "");
    assert!(!items.contains("weight"));
    let e = load(&profile_source(&items)).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("profile/tables/items.schema.toml"), "{msg}");
    assert!(msg.contains("engine column `weight` is missing"), "{msg}");
    assert!(matches!(
        &e.problems[0].kind,
        cs_profile::ProblemKind::TableSchema(TableSchemaError::RemovedColumn { .. })
    ));
}

#[test]
fn t_tbl_02_table_compiled_against_old_schema_is_refused() {
    let profile = load(&profile_source(ITEMS_EXTENDED)).unwrap();
    // Built with the engine's schema, before the profile added `glow`.
    let old = build_items(&engine_items());
    let e = profile.tables().open("items", &old).unwrap_err();
    assert!(matches!(
        &e,
        TableOpenError::Table { error, .. } if matches!(**error, TableError::SchemaMismatch { .. })
    ));
    let msg = e.to_string();
    assert!(
        msg.contains("items") && msg.contains(&engine_items().hash().to_hex()),
        "{msg}"
    );

    // And the other way: a table built with the extended schema does not open as the plain engine table.
    let engine_only = EffectiveTables::engine_only(&engine_tables());
    let new = build_items(profile.tables().schema("items").unwrap());
    assert!(engine_only.open("items", &new).is_err());
    assert!(engine_only.open("items", &old).is_ok());
}

#[test]
fn engine_table_without_profile_schema_keeps_engine_schema() {
    let src = MemorySource::new().with("profile/profile.toml", manifest("1.0", &[], &[]));
    let profile = load(&src).unwrap();
    let t = profile.tables().get("items").unwrap();
    assert_eq!(t.origin, TableOrigin::Engine);
    assert_eq!(t.schema, engine_items());
}

#[test]
fn profile_may_reorder_columns_and_change_defaults() {
    let items = r#"
[[column]]
name = "glow"
type = "bool"

[[column]]
name = "weight"
type = "f32"
min = 0.0
default = 1.0

[[column]]
name = "name"
type = "string"
max_len = 64

[[column]]
name = "id"
type = "u32"
key = true
"#;
    let profile = load(&profile_source(items)).unwrap();
    let s = profile.tables().schema("items").unwrap();
    assert_eq!(s.columns()[0].name, "glow");
}

#[test]
fn invalid_profile_schema_files_name_the_file() {
    let msg = load(&profile_source(
        "[[column]]\nname = \"id\"\ntype = \"u32\"\nkey = true\nbogus = 1\n",
    ))
    .unwrap_err()
    .to_string();
    assert!(
        msg.contains("profile/tables/items.schema.toml") && msg.contains("bogus"),
        "{msg}"
    );

    // Declared but missing, and present but undeclared.
    let src = MemorySource::new()
        .with("profile/profile.toml", manifest("1.0", &[], &["mounts"]))
        .with("profile/tables/items.schema.toml", ITEMS_EXTENDED);
    let msg = load(&src).unwrap_err().to_string();
    assert!(msg.contains("profile/tables/mounts.schema.toml"), "{msg}");
    assert!(
        msg.contains("profile/tables/items.schema.toml: unexpected file"),
        "{msg}"
    );
}

#[test]
fn effective_tables_from_schemas() {
    let mut profile = BTreeMap::new();
    profile.insert("items".to_owned(), Schema::from_toml(ITEMS_EXTENDED).unwrap());
    profile.insert("mounts".to_owned(), Schema::from_toml(MOUNTS).unwrap());
    let t = EffectiveTables::build(&engine_tables(), profile).unwrap();
    assert_eq!(t.iter().map(|(n, _)| n).collect::<Vec<_>>(), ["items", "mounts"]);
}

#[test]
fn engine_declarations_merge() {
    let mut t = EngineTables::new();
    t.declare("items", engine_items()).unwrap();
    // Another crate declares the columns it reads: shared ones identical, new ones appended.
    let more = Schema::new(vec![
        ColumnDef::scalar("id", ScalarType::int(IntType::U32)).key(),
        ColumnDef::new("tags", ColumnType::list(ScalarType::string())),
    ])
    .unwrap();
    t.declare("items", more).unwrap();
    let names: Vec<_> = t
        .get("items")
        .unwrap()
        .columns()
        .iter()
        .map(|c| c.name.clone())
        .collect();
    assert_eq!(names, ["id", "name", "weight", "tags"]);

    let conflict = Schema::new(vec![
        ColumnDef::scalar("id", ScalarType::int(IntType::U32)).key(),
        ColumnDef::scalar("name", ScalarType::string()),
    ])
    .unwrap();
    assert!(matches!(
        t.declare("items", conflict),
        Err(DeclareError::ColumnConflict { .. })
    ));
    let other_key = Schema::new(vec![ColumnDef::scalar("code", ScalarType::string()).key()]).unwrap();
    assert!(matches!(
        t.declare("items", other_key),
        Err(DeclareError::KeyConflict { .. })
    ));
    assert!(matches!(
        t.declare("Bad", engine_items()),
        Err(DeclareError::InvalidName(_))
    ));

    fn registrar(t: &mut EngineTables) -> Result<(), DeclareError> {
        t.declare("items", engine_items())
    }
    let t = EngineTables::from_registrars(&[registrar, registrar]).unwrap();
    assert_eq!(t.len(), 1);
}
