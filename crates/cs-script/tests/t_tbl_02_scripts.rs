//! T-TBL-02, script half (TBL-010 to TBL-012, TBL-040, ARCH-055): a profile adds a column to an engine table
//! and adds a whole table; tables compiled with the effective schemas are opened through `cs-profile`, handed
//! to the script host, and a rule reads both through `tables.<name>` by column name. (The non-script half is
//! `cs-profile/tests/t_tbl_02.rs`.)

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::sync::Arc;

use common::{host_with, with_logs};
use cs_formats::table::{
    ColumnDef, FloatType, IntType, NoResolver, RowInput, ScalarType, Schema, TableBuilder,
};
use cs_profile::{EngineTables, MemorySource, Profile, ProfileSchema, TableOrigin};
use cs_script::{CompiledTables, DefaultRule, RowValue, RuleSignature, TableSource, Value, ValueType};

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

[[column]]
name = "terrain"
type = "flags"
values = ["road", "grass", "sand"]

[[column]]
name = "rider"
type = "u32"
nullable = true
"#;

const MANIFEST: &str = "name = \"test-profile\"\nversion = \"0.1.0\"\nprofile_api = \"1.0\"\n\n\
                        [parts]\nvalues = []\ntables = [\"items\", \"mounts\"]\n";

/// Loads the profile, compiles both tables against its effective schemas, and opens them from the source
/// the way a program does at start-up.
fn profile_tables() -> CompiledTables {
    let src = MemorySource::new()
        .with("profile/profile.toml", MANIFEST)
        .with("profile/tables/items.schema.toml", ITEMS_EXTENDED)
        .with("profile/tables/mounts.schema.toml", MOUNTS);
    let profile = Profile::load(&src, &ProfileSchema::new(), &engine_tables()).unwrap();
    let tables = profile.tables();
    assert_eq!(tables.get("items").unwrap().origin, TableOrigin::Extended);
    assert_eq!(tables.get("mounts").unwrap().origin, TableOrigin::Profile);

    let mut items = TableBuilder::new(tables.schema("items").unwrap());
    for (id, name, weight, glow) in [(7u32, "lamp", 1.5, Some(true)), (3, "rock", 9.0, None)] {
        let mut row = RowInput::new(())
            .with("id", id)
            .with("name", name)
            .with("weight", weight);
        if let Some(g) = glow {
            row = row.with("glow", g);
        }
        assert!(items.push_row(row));
    }
    let mut mounts = TableBuilder::new(tables.schema("mounts").unwrap());
    for (id, speed, gait, terrain, rider) in [
        (1u32, 12.5, "trot", vec!["road", "grass"], Some(7u32)),
        (2, 30.0, "gallop", vec![], None),
    ] {
        assert!(
            mounts.push_row(
                RowInput::new(())
                    .with("id", id)
                    .with("speed", speed)
                    .with("gait", gait)
                    .with("terrain", terrain)
                    .with("rider", rider)
            )
        );
    }
    let src = src
        .with(
            "tables/items.cstbl",
            items.finish(&NoResolver).unwrap().into_bytes(),
        )
        .with(
            "tables/mounts.cstbl",
            mounts.finish(&NoResolver).unwrap().into_bytes(),
        );

    let mut out = CompiledTables::new();
    for (name, _) in tables.iter() {
        out.insert(name, tables.open_from(&src, name).unwrap());
    }
    out
}

const RULES: &str = r#"
return {
    -- Reads the column the profile added to an engine table, and the table the profile added.
    describe = function(item_id, mount_id)
        local item = tables.items:get(item_id)
        local mount = tables.mounts:get(mount_id)
        if item == nil or mount == nil then
            return { found = false, glow = false, speed = 0, gait = "walk", roads = false, rider = nil }
        end
        return {
            found = true,
            glow = item.glow,
            speed = mount.speed,
            gait = mount.gait,
            roads = mount.terrain.road == true,
            rider = mount.rider,
        }
    end,

    -- :count(), :find() with a leading key part, and a row reached through another row's column.
    summary = function()
        local glowing = {}
        for _, id in { 3, 7, 99 } do
            local rows = tables.items:find(id)
            for _, r in rows do
                if r.glow then table.insert(glowing, r.name) end
            end
        end
        local rider = tables.items:get(tables.mounts:get(1).rider)
        return tables.items:count() .. "/" .. tables.mounts:count() .. ":" .. table.concat(glowing, ",")
            .. ":" .. rider.name
    end,

    -- A row passed in as an input is read the same way.
    heavier = function(item, than)
        return item.weight > than
    end,

    -- Rows are read-only.
    tamper = function()
        tables.items:get(7).glow = false
        return true
    end,
}
"#;

fn signatures() -> Vec<RuleSignature> {
    let describe_out = [
        ("found", ValueType::Bool),
        ("glow", ValueType::Bool),
        ("speed", ValueType::real_range(0.0, 50.0)),
        ("gait", ValueType::enumeration(&["walk", "trot", "gallop"])),
        ("roads", ValueType::Bool),
        ("rider", ValueType::optional(ValueType::int())),
    ];
    vec![
        RuleSignature::new(
            "describe",
            &[("item", ValueType::int()), ("mount", ValueType::int())],
            ValueType::Bool,
            DefaultRule::constant(Value::Nil),
        )
        .with_outputs(&describe_out),
        RuleSignature::new(
            "summary",
            &[],
            ValueType::string(),
            DefaultRule::constant(Value::str("default")),
        ),
        RuleSignature::new(
            "heavier",
            &[("item", ValueType::row("items")), ("than", ValueType::real())],
            ValueType::Bool,
            DefaultRule::constant(Value::Bool(false)),
        ),
        RuleSignature::new(
            "tamper",
            &[],
            ValueType::Bool,
            DefaultRule::constant(Value::Bool(false)),
        ),
    ]
}

#[test]
fn t_tbl_02_scripts_read_an_added_column_and_an_added_table() {
    let tables: Arc<dyn TableSource> = Arc::new(profile_tables());
    let mut h = host_with(
        &[("profile/rules/tables.luau", RULES)],
        signatures(),
        common::options().with_tables(Arc::clone(&tables)),
    );

    assert_eq!(
        h.call("describe", &[Value::Int(7), Value::Int(1)]).unwrap(),
        Value::record([
            ("found", Value::Bool(true)),
            ("glow", Value::Bool(true)),
            ("speed", Value::Real(12.5)),
            ("gait", Value::enum_name("trot")),
            ("roads", Value::Bool(true)),
            ("rider", Value::Int(7)),
        ])
    );
    // The added column's default, an added table's null and empty flags.
    assert_eq!(
        h.call("describe", &[Value::Int(3), Value::Int(2)]).unwrap(),
        Value::record([
            ("found", Value::Bool(true)),
            ("glow", Value::Bool(false)),
            ("speed", Value::Real(30.0)),
            ("gait", Value::enum_name("gallop")),
            ("roads", Value::Bool(false)),
        ])
    );
    // Missing keys find nothing.
    assert_eq!(
        h.call("describe", &[Value::Int(8), Value::Int(1)])
            .unwrap()
            .field("found"),
        Some(Value::Bool(false))
    );

    assert_eq!(h.call("summary", &[]).unwrap(), Value::str("2/2:lamp:lamp"));

    let lamp = RowValue::lookup(tables.as_ref(), "items", &[Value::Int(7)]).unwrap();
    let rock = RowValue::lookup(tables.as_ref(), "items", &[Value::Int(3)]).unwrap();
    assert_eq!(lamp.get("glow"), Some(Value::Bool(true)));
    assert_eq!(
        h.call("heavier", &[Value::Row(rock), Value::Real(2.0)]).unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        h.call("heavier", &[Value::Row(lamp.clone()), Value::Real(2.0)])
            .unwrap(),
        Value::Bool(false)
    );
    // A row of another table is refused as an input.
    let mount = RowValue::lookup(tables.as_ref(), "mounts", &[Value::Int(1)]).unwrap();
    assert!(h.call("heavier", &[Value::Row(mount), Value::Real(1.0)]).is_err());

    for name in ["describe", "summary", "heavier"] {
        assert_eq!(h.consecutive_failures(name), 0, "{name}");
    }

    // Writing to a row fails the call and leaves the table unchanged.
    with_logs(|logs| {
        assert_eq!(h.call("tamper", &[]).unwrap(), Value::Bool(false));
        assert_eq!(
            logs.lines_with(&["rule script failed", "tamper", "read-only"])
                .len(),
            1,
            "{}",
            logs.text()
        );
    });
    assert_eq!(lamp.get("glow"), Some(Value::Bool(true)));
}

#[test]
fn t_tbl_02_scripts_table_api_errors() {
    let tables: Arc<dyn TableSource> = Arc::new(profile_tables());
    let src = "return {
        no_table = function() return tables.nope:count() end,
        no_key = function() return tables.items:get() ~= nil end,
        bad_key = function() return tables.items:get({}) ~= nil end,
        wrong_type = function() return tables.items:get('7') == nil and tables.items:get(7.5) == nil end,
        unknown_column = function() return tables.items:get(7).nope == nil end,
    }";
    let sig =
        |n: &str| RuleSignature::new(n, &[], ValueType::Bool, DefaultRule::constant(Value::Bool(false)));
    let names = ["no_table", "no_key", "bad_key", "wrong_type", "unknown_column"];
    let mut h = host_with(
        &[("profile/rules/e.luau", src)],
        names.iter().map(|n| sig(n)).collect(),
        common::options().with_tables(tables),
    );
    // Misuse fails the call.
    for n in ["no_table", "no_key", "bad_key"] {
        assert_eq!(h.call(n, &[]).unwrap(), Value::Bool(false), "{n}");
        assert_eq!(h.consecutive_failures(n), 1, "{n}");
    }
    // A key of the wrong type, or an unknown column, finds nothing.
    for n in ["wrong_type", "unknown_column"] {
        assert_eq!(h.call(n, &[]).unwrap(), Value::Bool(true), "{n}");
    }
}
