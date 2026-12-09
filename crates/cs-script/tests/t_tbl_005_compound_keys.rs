//! TBL-005 and TBL-040 (ARCH-055): rules read tables with compound keys. A profile declares tables keyed by
//! two and by three parts in its schema files (TBL-014); they are compiled with `cs-formats`' table builder
//! and opened through `cs_script::profile::open_tables`, the path programs use at start-up, so the adapter
//! takes the key arity from the compiled table itself (TBL-013).
//!
//! `tables.<name>:get(k1, …)` takes the whole key, one argument per key part in key-part order; any other
//! count fails the call. `:find(k1, …)` takes 1 to all leading parts and gives the matching rows in key order.
//! Rows expose every key part as an ordinary column, by name and when iterated.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::sync::Arc;

use common::{host_with, with_logs};
use cs_formats::table::{NoResolver, RowInput, TableBuilder};
use cs_profile::{EngineTables, MemorySource, Profile, ProfileSchema};
use cs_script::profile::open_tables;
use cs_script::{
    CompiledTables, DefaultRule, RowValue, RuleSignature, ScriptHost, ScriptTable, TableSource, Value,
    ValueType,
};

/// A two-part key, `(look, clip)`: a `u32` part and a `string` part. Neither part alone is unique.
const TIMINGS: &str = r#"
key = ["look", "clip"]

[[column]]
name = "cast_time"
type = "f32"
min = 0

[[column]]
name = "clip"
type = "string"
max_len = 32

[[column]]
name = "look"
type = "u32"
max = 65535

[[column]]
name = "fire_at"
type = "f32"
min = 0
max = 1
"#;

/// A three-part key with the other part types: `i32`, `u64` and `bool`.
const STANCES: &str = r#"
key = ["band", "step", "open"]

[[column]]
name = "band"
type = "i32"

[[column]]
name = "step"
type = "u64"

[[column]]
name = "open"
type = "bool"

[[column]]
name = "label"
type = "string"
"#;

/// A one-column key, unchanged by compound keys.
const LOOKS: &str = r#"
[[column]]
name = "id"
type = "u32"
key = true

[[column]]
name = "name"
type = "string"
"#;

const MANIFEST: &str = "name = \"compound-profile\"\nversion = \"0.1.0\"\nprofile_api = \"1.0\"\n\n\
                        [parts]\nvalues = []\ntables = [\"timings\", \"stances\", \"looks\"]\n";

/// `timings` rows, in source order (not key order): `(look, clip, cast_time, fire_at)`.
const TIMING_ROWS: [(u32, &str, f32, f32); 5] = [
    (12, "swing", 0.5, 0.25),
    (7, "thrust", 1.25, 0.5),
    (7, "cast", 2.0, 0.75),
    (12, "cast", 1.5, 0.5),
    (3, "swing", 0.75, 1.0),
];

/// Loads the profile, compiles its tables against their effective schemas, and opens them as a program
/// does.
fn profile_tables() -> CompiledTables {
    let src = MemorySource::new()
        .with("profile/profile.toml", MANIFEST)
        .with("profile/tables/timings.schema.toml", TIMINGS)
        .with("profile/tables/stances.schema.toml", STANCES)
        .with("profile/tables/looks.schema.toml", LOOKS);
    let profile = Profile::load(&src, &ProfileSchema::new(), &EngineTables::new()).unwrap();
    let schemas = profile.tables();

    let mut timings = TableBuilder::new(schemas.schema("timings").unwrap());
    for (look, clip, cast_time, fire_at) in TIMING_ROWS {
        assert!(
            timings.push_row(
                RowInput::new(())
                    .with("look", look)
                    .with("clip", clip)
                    .with("cast_time", cast_time)
                    .with("fire_at", fire_at)
            )
        );
    }
    let mut stances = TableBuilder::new(schemas.schema("stances").unwrap());
    for (band, step, open, label) in [
        (-2i32, 5u64, true, "low-open"),
        (-2, 5, false, "low-shut"),
        (4, 1, false, "high"),
        (-2, 9, false, "low-late"),
    ] {
        assert!(
            stances.push_row(
                RowInput::new(())
                    .with("band", band)
                    .with("step", step)
                    .with("open", open)
                    .with("label", label)
            )
        );
    }
    let mut looks = TableBuilder::new(schemas.schema("looks").unwrap());
    for (id, name) in [(7u32, "robe"), (12, "plate")] {
        assert!(looks.push_row(RowInput::new(()).with("id", id).with("name", name)));
    }

    let src = src
        .with(
            "tables/timings.cstbl",
            timings.finish(&NoResolver).unwrap().into_bytes(),
        )
        .with(
            "tables/stances.cstbl",
            stances.finish(&NoResolver).unwrap().into_bytes(),
        )
        .with(
            "tables/looks.cstbl",
            looks.finish(&NoResolver).unwrap().into_bytes(),
        );
    open_tables(&profile, &src).unwrap()
}

fn table(tables: &CompiledTables, name: &str) -> Arc<dyn ScriptTable> {
    tables.table(name).unwrap()
}

fn bool_rule(name: &str) -> RuleSignature {
    RuleSignature::new(
        name,
        &[],
        ValueType::Bool,
        DefaultRule::constant(Value::Bool(false)),
    )
}

fn host(src: &str, sigs: Vec<RuleSignature>, tables: Arc<dyn TableSource>) -> ScriptHost {
    host_with(
        &[("profile/rules/compound.luau", src)],
        sigs,
        common::options().with_tables(tables),
    )
}

/// The adapter takes each table's key arity from the compiled table.
#[test]
fn t_tbl_005_adapter_carries_the_compiled_key_arity() {
    let tables = profile_tables();
    assert_eq!(table(&tables, "timings").key_parts(), 2);
    assert_eq!(table(&tables, "stances").key_parts(), 3);
    assert_eq!(table(&tables, "looks").key_parts(), 1);
}

/// `get` with the whole key finds the row; a partial, over-long, mistyped or missing key finds nothing;
/// `find` gives the rows sharing leading parts, in key order.
#[test]
fn t_tbl_005_adapter_get_and_find_by_compound_key() {
    let tables = profile_tables();
    let timings = table(&tables, "timings");
    let cast_time = |key: &[Value]| {
        let row = timings.get(key)?;
        timings.cell(row, "cast_time").unwrap()
    };
    assert_eq!(
        cast_time(&[Value::Int(7), Value::str("cast")]),
        Some(Value::Real(2.0))
    );
    assert_eq!(
        cast_time(&[Value::Int(12), Value::str("cast")]),
        Some(Value::Real(1.5))
    );
    assert_eq!(
        cast_time(&[Value::Int(3), Value::str("swing")]),
        Some(Value::Real(0.75))
    );
    // A key that is not in the table, parts swapped, a wrong type, out of the part's range.
    for key in [
        vec![Value::Int(7), Value::str("swing")],
        vec![Value::Int(8), Value::str("cast")],
        vec![Value::str("cast"), Value::Int(7)],
        vec![Value::Int(7), Value::Int(1)],
        vec![Value::Int(-7), Value::str("cast")],
        vec![Value::Real(7.0), Value::str("cast")],
    ] {
        assert_eq!(timings.get(&key), None, "{key:?}");
    }
    // Not the whole key.
    assert_eq!(timings.get(&[Value::Int(7)]), None);
    assert_eq!(
        timings.get(&[Value::Int(7), Value::str("cast"), Value::Int(0)]),
        None
    );
    assert_eq!(timings.get(&[]), None);

    // Rows sorted by the tuple: by look, then by clip's bytes.
    let keys: Vec<(Value, Value)> = (0..timings.len())
        .map(|r| {
            (
                timings.cell(r, "look").unwrap().unwrap(),
                timings.cell(r, "clip").unwrap().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        keys,
        [
            (Value::Int(3), Value::str("swing")),
            (Value::Int(7), Value::str("cast")),
            (Value::Int(7), Value::str("thrust")),
            (Value::Int(12), Value::str("cast")),
            (Value::Int(12), Value::str("swing")),
        ]
    );
    assert_eq!(timings.find(&[Value::Int(7)]), 1..3);
    assert_eq!(timings.find(&[Value::Int(12), Value::str("swing")]), 4..5);
    assert!(timings.find(&[Value::Int(5)]).is_empty());
    assert!(timings.find(&[Value::str("7")]).is_empty());
    assert!(timings.find(&[]).is_empty());
    assert!(
        timings
            .find(&[Value::Int(7), Value::str("cast"), Value::Int(1)])
            .is_empty()
    );

    // Three parts, with i32, u64 and bool parts.
    let stances = table(&tables, "stances");
    let label = |key: &[Value]| stances.cell(stances.get(key)?, "label").unwrap();
    assert_eq!(
        label(&[Value::Int(-2), Value::Int(5), Value::Bool(true)]),
        Some(Value::str("low-open"))
    );
    assert_eq!(
        label(&[Value::Int(-2), Value::Int(5), Value::Bool(false)]),
        Some(Value::str("low-shut"))
    );
    assert_eq!(label(&[Value::Int(-2), Value::Int(5), Value::Int(1)]), None);
    assert_eq!(label(&[Value::Int(-2), Value::Int(5)]), None);
    // `false` before `true`; signed integers numerically.
    let labels: Vec<Value> = stances
        .find(&[Value::Int(-2)])
        .map(|r| stances.cell(r, "label").unwrap().unwrap())
        .collect();
    assert_eq!(
        labels,
        [
            Value::str("low-shut"),
            Value::str("low-open"),
            Value::str("low-late")
        ]
    );
    assert_eq!(stances.find(&[Value::Int(-2), Value::Int(5)]).len(), 2);

    // A row reached from Rust by its whole compound key.
    let row = RowValue::lookup(&tables, "timings", &[Value::Int(12), Value::str("cast")]).unwrap();
    assert_eq!(row.get("look"), Some(Value::Int(12)));
    assert_eq!(row.get("clip"), Some(Value::str("cast")));
    assert!(RowValue::lookup(&tables, "timings", &[Value::Int(12)]).is_none());
}

/// From Luau: `:get` with both parts finds the row and a missing key is nil; one or three parts fail the
/// call (the defined error); `:find` and iterating a row expose both key parts.
#[test]
fn t_tbl_005_rules_get_find_and_iterate_compound_keys() {
    let tables: Arc<dyn TableSource> = Arc::new(profile_tables());
    let src = r#"
        return {
            whole = function()
                local r = tables.timings:get(7, "cast")
                return r ~= nil and r.look == 7 and r.clip == "cast" and r.cast_time == 2
                    and tables.timings:get(12, "swing").fire_at == 0.25
                    and tables.stances:get(-2, 5, false).label == "low-shut"
                    and tables.looks:get(12).name == "plate"
            end,
            missing = function()
                return tables.timings:get(7, "swing") == nil and tables.timings:get(99, "cast") == nil
                    and tables.timings:get("cast", 7) == nil and tables.timings:get(7, 1) == nil
                    and tables.timings:get(7.5, "cast") == nil and tables.stances:get(-2, 5, 1) == nil
            end,
            one_part = function() return tables.timings:get(7) ~= nil end,
            three_parts = function() return tables.timings:get(7, "cast", 1) ~= nil end,
            stance_two = function() return tables.stances:get(-2, 5) ~= nil end,
            look_two = function() return tables.looks:get(7, "cast") ~= nil end,
            find_too_many = function() return #tables.timings:find(7, "cast", 1) > 0 end,
            find = function()
                local out = {}
                for _, r in tables.timings:find(7) do
                    table.insert(out, r.look .. "/" .. r.clip)
                end
                for _, r in tables.timings:find(12, "swing") do
                    table.insert(out, r.look .. "/" .. r.clip)
                end
                table.insert(out, tostring(#tables.timings:find(5)))
                return table.concat(out, ",")
            end,
            iterate = function()
                local seen = {}
                for column, value in tables.timings:get(12, "cast") do
                    seen[column] = value
                end
                return seen.look == 12 and seen.clip == "cast" and seen.cast_time == 1.5
                    and seen.fire_at == 0.5
            end,
        }
    "#;
    let errors = [
        "one_part",
        "three_parts",
        "stance_two",
        "look_two",
        "find_too_many",
    ];
    let mut sigs: Vec<RuleSignature> = ["whole", "missing", "iterate"]
        .into_iter()
        .chain(errors)
        .map(bool_rule)
        .collect();
    sigs.push(RuleSignature::new(
        "find",
        &[],
        ValueType::string(),
        DefaultRule::constant(Value::str("default")),
    ));
    let mut h = host(src, sigs, tables);

    for n in ["whole", "missing", "iterate"] {
        assert_eq!(h.call(n, &[]).unwrap(), Value::Bool(true), "{n}");
        assert_eq!(h.consecutive_failures(n), 0, "{n}");
    }
    assert_eq!(
        h.call("find", &[]).unwrap(),
        Value::str("7/cast,7/thrust,12/swing,0")
    );
    assert_eq!(h.consecutive_failures("find"), 0);

    // A wrong number of key parts fails the call, naming the table and the arity, and falls back.
    with_logs(|logs| {
        for (n, table, parts, got) in [
            ("one_part", "timings", 2, 1),
            ("three_parts", "timings", 2, 3),
            ("stance_two", "stances", 3, 2),
            ("look_two", "looks", 1, 2),
        ] {
            assert_eq!(h.call(n, &[]).unwrap(), Value::Bool(false), "{n}");
            assert_eq!(h.consecutive_failures(n), 1, "{n}");
            let message = format!("tables.{table}:get takes the whole key ({parts} part(s)), got {got}");
            assert_eq!(
                logs.lines_with(&["rule script failed", n, &message]).len(),
                1,
                "{n}: {}",
                logs.text()
            );
        }
        assert_eq!(h.call("find_too_many", &[]).unwrap(), Value::Bool(false));
        assert_eq!(
            logs.lines_with(&["timings:find takes 1 to 2 leading key part(s), got 3"])
                .len(),
            1,
            "{}",
            logs.text()
        );
    });
}

/// The regression case: a timing rule reads a table keyed `(look, clip)` on every call. It returns the
/// table's values, never its default, and is never disabled, however often it runs.
#[test]
fn t_tbl_005_rule_reading_a_two_part_table_does_not_fall_back() {
    let tables: Arc<dyn TableSource> = Arc::new(profile_tables());
    let src = r#"
        return {
            timing = function(look, clip)
                local row = tables.timings:get(look, clip)
                if row == nil then
                    return { cast_time = 0, fire_at = 1 }
                end
                return { cast_time = row.cast_time, fire_at = row.fire_at }
            end,
        }
    "#;
    let sig = RuleSignature::new(
        "timing",
        &[("look", ValueType::int()), ("clip", ValueType::string())],
        ValueType::Bool,
        DefaultRule::constant(Value::record([
            ("cast_time", Value::Real(9.0)),
            ("fire_at", Value::Real(1.0)),
        ])),
    )
    .with_outputs(&[
        ("cast_time", ValueType::real_range(0.0, 60.0)),
        ("fire_at", ValueType::real_range(0.0, 1.0)),
    ]);
    let mut h = host(src, vec![sig.clone()], tables.clone());
    let disable_after = common::config().disable_after;

    with_logs(|logs| {
        // A timing rule that fails is logged here, so the silence below is the table reads'.
        let failing = "return { timing = function(look, clip) error('probe failure') end }";
        let mut failing = host(failing, vec![sig], tables);
        failing
            .call("timing", &[Value::Int(7), Value::str("cast")])
            .unwrap();
        assert_eq!(
            logs.lines_with(&["rule script failed", "timing", "probe failure"])
                .len(),
            1,
            "{}",
            logs.text()
        );
        logs.clear();

        for i in 0..=disable_after * 2 {
            for (look, clip, cast_time, fire_at) in TIMING_ROWS {
                let out = h
                    .call("timing", &[Value::Int(i64::from(look)), Value::str(clip)])
                    .unwrap();
                assert_eq!(
                    out,
                    Value::record([
                        ("cast_time", Value::Real(f64::from(cast_time))),
                        ("fire_at", Value::Real(f64::from(fire_at))),
                    ]),
                    "call {i}: ({look}, {clip})"
                );
            }
        }
        assert_eq!(h.consecutive_failures("timing"), 0);
        assert!(!h.is_disabled("timing"));
        assert!(
            logs.lines_with(&["rule script failed"]).is_empty(),
            "{}",
            logs.text()
        );
    });
}
