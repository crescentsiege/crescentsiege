//! T-SVD-02 for the four M6 tables and TBL-010 extensions.

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::collections::BTreeMap;

use cs_formats::table::{KeyRef, Lookup, Schema, Table, Value, source};
use cs_pack_core::Role;
use cs_profile::{
    EffectiveTables,
    engine::{engine_tables, npcs::*},
};

const SOURCES: [(&str, &str, &str); 4] = [
    (NPC_TEMPLATES, "[[row]]\nid = 1\nlook = 3\n", "id,look\n1,3\n"),
    (
        NPC_COMBAT,
        "[[row]]\nid = 1\nflags = ['object', 'ranged_in_outer_range', 'reserve_slot']\naggression = 'peaceful'\n",
        "id,flags,aggression\n1,object|ranged_in_outer_range|reserve_slot,peaceful\n",
    ),
    (
        RESPAWN_POINTS,
        "[[row]]\nid = 1\nzone = 4\nnation = 0\narea = [0, 0, 8, 8]\n",
        "id,zone,nation,area\n1,4,0,0;0;8;8\n",
    ),
    (
        LEVELS,
        "[[row]]\nlevel = 1\nexperience = 15\n",
        "level,experience\n1,15\n",
    ),
];

fn known_key(table: &str, key: KeyRef<'_>) -> Option<bool> {
    Some(
        key == KeyRef::U32(match table {
            NPC_TEMPLATES | NPC_COMBAT => 1,
            "looks" => 3,
            "zones" => 4,
            _ => return None,
        }),
    )
}

fn compile(schema: &Schema, file: &str, input: &str) -> Result<Table, String> {
    let resolver = |target: &str, key: KeyRef<'_>| match known_key(target, key) {
        Some(true) => Lookup::Found,
        Some(false) => Lookup::Missing,
        None => Lookup::Unknown,
    };
    let compiled =
        source::compile_with_schema(schema, file, input.as_bytes(), &resolver, &Default::default()).map_err(
            |errors| {
                errors
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("\n")
            },
        )?;
    Table::from_bytes_expecting(&compiled.bytes, schema).map_err(|error| error.to_string())
}

#[test]
fn four_builtin_tables_compile_from_both_source_forms() {
    let engine = engine_tables().unwrap();
    assert_eq!(table_role(NPC_TEMPLATES), Some(Role::Both));
    assert_eq!(table_role(NPC_COMBAT), Some(Role::Server));
    assert_eq!(table_role(RESPAWN_POINTS), Some(Role::Server));
    assert_eq!(table_role(LEVELS), Some(Role::Both));
    for (name, toml, csv) in SOURCES {
        let schema = engine.get(name).unwrap();
        let from_toml = compile(schema, &format!("tables/{name}.toml"), toml).unwrap();
        let from_csv = compile(schema, &format!("tables/{name}.csv"), csv).unwrap();
        assert_eq!(from_toml.as_bytes(), from_csv.as_bytes());
        validate_table("fixture", name, &from_toml, known_key).unwrap();
    }
}

#[test]
fn invalid_sources_identify_file_row_and_column() {
    let engine = engine_tables().unwrap();
    for (name, toml, csv, column, reason) in [
        (
            NPC_TEMPLATES,
            "[[row]]\nid = 2\n",
            "id\n2\n",
            "id",
            "no matching npc_combat row",
        ),
        (NPC_COMBAT, "[[row]]\nid = 2\n", "id\n2\n", "id", "npc_templates"),
        (
            NPC_TEMPLATES,
            "[[row]]\nid = 1\nlook = 5\n",
            "id,look\n1,5\n",
            "look",
            "looks",
        ),
        (
            NPC_COMBAT,
            "[[row]]\nid = 1\nflags = ['object']\n",
            "id,flags\n1,object\n",
            "aggression",
            "requires peaceful",
        ),
        (
            NPC_COMBAT,
            "[[row]]\nid = 1\nflags = ['healer']\nattack_range = 0\n",
            "id,flags,attack_range\n1,healer,0\n",
            "search_range",
            "requires a positive",
        ),
        (
            NPC_COMBAT,
            "[[row]]\nid = 1\nmoney_min = 2\n",
            "id,money_min\n1,2\n",
            "money_min",
            "exceeds",
        ),
        (
            RESPAWN_POINTS,
            "[[row]]\nid = 1\nzone = 4\nnation = 0\narea = [0,0,1,1]\n[[row]]\nid = 2\nzone = 4\nnation = 0\narea = [0,0,1,1]\n",
            "id,zone,nation,area\n1,4,0,0;0;1;1\n2,4,0,0;0;1;1\n",
            "nation",
            "duplicate unique set",
        ),
        (
            LEVELS,
            "[[row]]\nlevel = 1\nexperience = 2\n[[row]]\nlevel = 3\nexperience = 4\n",
            "level,experience\n1,2\n3,4\n",
            "level",
            "expected consecutive level 2",
        ),
    ] {
        for (ext, input) in [("toml", toml), ("csv", csv)] {
            let file = format!("tables/{name}.{ext}");
            let error = compile(engine.get(name).unwrap(), &file, input)
                .and_then(|table| validate_table(&file, name, &table, known_key))
                .unwrap_err();
            for expected in [&file, column, reason] {
                assert!(error.contains(expected), "{error}");
            }
            let has_line = error
                .strip_prefix(&file)
                .is_some_and(|suffix| suffix.as_bytes().get(1).is_some_and(u8::is_ascii_digit));
            assert!(error.contains("row key ") || has_line, "{error}");
        }
    }
}

#[test]
fn profile_adds_a_readable_combat_column() {
    let engine = engine_tables().unwrap();
    let mut columns = engine.get(NPC_COMBAT).unwrap().columns().to_vec();
    let extra = Schema::from_toml(
        "[[column]]\nname = 'resistance'\ntype = 'u16'\n[[column]]\nname = 'id'\ntype = 'u32'\nkey = true\n",
    )
    .unwrap();
    columns.extend(extra.column("resistance").cloned());
    let profile = BTreeMap::from([(NPC_COMBAT.to_owned(), Schema::new(columns).unwrap())]);
    let effective = EffectiveTables::build(&engine, profile).unwrap();
    let extended = effective.schema(NPC_COMBAT).unwrap();
    let table = compile(extended, "tables/npc_combat.csv", "id,resistance\n1,12\n").unwrap();
    let table = effective.open(NPC_COMBAT, table.as_bytes()).unwrap();
    assert_eq!(table.get(1_u32).unwrap().get("resistance"), Some(Value::UInt(12)));
}

#[test]
fn profile_extension_must_keep_the_respawn_unique_set() {
    let engine = engine_tables().unwrap();
    let base = engine.get(RESPAWN_POINTS).unwrap();
    let mut columns = base.columns().to_vec();
    columns.push(
        cs_formats::table::ColumnDef::scalar("comment", cs_formats::table::ScalarType::Text).nullable(),
    );
    let profile = |schema| BTreeMap::from([(RESPAWN_POINTS.to_owned(), schema)]);
    let errors = EffectiveTables::build(&engine, profile(Schema::new(columns.clone()).unwrap())).unwrap_err();
    assert_eq!(
        errors,
        [(
            RESPAWN_POINTS.to_owned(),
            cs_profile::TableSchemaError::RemovedUniqueSet {
                table: RESPAWN_POINTS.to_owned(),
                columns: base.unique_sets()[0].clone(),
            }
        )]
    );

    let extended = Schema::with_unique_sets(columns, base.unique_sets().to_vec()).unwrap();
    let effective = EffectiveTables::build(&engine, profile(extended)).unwrap();
    let duplicate = "id,zone,nation,area\n1,4,0,0;0;1;1\n2,4,0,0;0;1;1\n";
    let error = compile(
        effective.schema(RESPAWN_POINTS).unwrap(),
        "respawn_points.csv",
        duplicate,
    )
    .unwrap_err();
    assert!(error.contains("duplicate unique set"), "{error}");
}

#[test]
fn svd_001_q_1561_reach_radius_is_nullable_and_bounded() {
    let engine = engine_tables().unwrap();
    let schema = engine.get(NPC_TEMPLATES).unwrap();
    let column = schema.column("reach_radius").unwrap();
    assert!(column.nullable);
    assert_eq!(column.default, None);

    let reach = |file: &str, input: &str| {
        let table = compile(schema, file, input).unwrap();
        validate_table(file, NPC_TEMPLATES, &table, known_key).unwrap();
        match table.get(1_u32).unwrap().get("reach_radius") {
            Some(Value::Null) => None,
            Some(Value::F32(value)) => Some(value),
            other => panic!("{file}: reach_radius is {other:?}"),
        }
    };
    for (file, input) in [
        ("tables/npc_templates.toml", "[[row]]\nid = 1\n"),
        ("tables/npc_templates.csv", "id\n1\n"),
    ] {
        assert_eq!(reach(file, input), None, "{file}");
    }
    for (file, input) in [
        (
            "tables/npc_templates.toml",
            "[[row]]\nid = 1\nreach_radius = 1.5\n",
        ),
        ("tables/npc_templates.csv", "id,reach_radius\n1,1.5\n"),
    ] {
        assert_eq!(reach(file, input), Some(1.5), "{file}");
    }

    for value in ["-0.5", "100.5"] {
        for (file, input) in [
            (
                "tables/npc_templates.toml",
                format!("[[row]]\nid = 1\nreach_radius = {value}\n"),
            ),
            (
                "tables/npc_templates.csv",
                format!("id,reach_radius\n1,{value}\n"),
            ),
        ] {
            let error = compile(schema, file, &input).unwrap_err();
            for expected in [file, "reach_radius"] {
                assert!(error.contains(expected), "{value}: {error}");
            }
        }
    }
}
