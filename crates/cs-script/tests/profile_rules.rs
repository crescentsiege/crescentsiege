//! The binding to the profile's rule registry (ARCH-051 to ARCH-055, WLD-111, TBL-010 to TBL-012, TBL-040):
//! T-TBL-02 in full through a real profile load, `derive_stats`'s default and fallbacks, and the sides.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::with_logs;
use cs_formats::table::{
    ColumnDef, FloatType, IntType, NoResolver, RowInput, ScalarType, Schema, TableBuilder,
};
use cs_profile::rules::{RuleDefault, RuleField, RuleType, engine_rule};
use cs_profile::{EngineTables, MemorySource, Profile, ProfileSchema, TableOrigin};
use cs_script::profile::{
    ProfileRulesError, RuleLoader, effect_id, engine_signatures, is_rule_asset, item_view, load_profile,
    open_tables, rgba8, signature, value_type,
};
use cs_script::{CallError, LoadProblem, ScriptHost, Side, TableSource, Value, ValueType, View, check};

// ---------------------------------------------------------------------------------------------------------
// Fixtures

/// The engine's declaration of `items` (test data: the engine's real tables are not needed here).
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

/// The profile's `items`: the engine columns plus `might`.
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
name = "might"
type = "u16"
default = 0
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
"#;

fn manifest(tables: &[&str]) -> String {
    let tables: Vec<String> = tables.iter().map(|t| format!("\"{t}\"")).collect();
    format!(
        "name = \"test-profile\"\nversion = \"0.1.0\"\nprofile_api = \"1.1\"\n\n[parts]\nvalues = []\n\
         tables = [{}]\n",
        tables.join(", ")
    )
}

/// A profile source that extends `items` with `might`, adds `mounts`, and carries both compiled tables.
fn source_with_tables() -> MemorySource {
    let src = MemorySource::new()
        .with("profile/profile.toml", manifest(&["items", "mounts"]))
        .with("profile/tables/items.schema.toml", ITEMS_EXTENDED)
        .with("profile/tables/mounts.schema.toml", MOUNTS);
    // Compile both tables against the effective schemas, as the release build does.
    let profile = Profile::load(&src, &ProfileSchema::new(), &engine_tables()).unwrap();
    let tables = profile.tables();
    let mut items = TableBuilder::new(tables.schema("items").unwrap());
    for (id, name, weight, might) in [(7u32, "lamp", 1.5, Some(30u16)), (3, "rock", 9.0, None)] {
        let mut row = RowInput::new(())
            .with("id", id)
            .with("name", name)
            .with("weight", weight);
        if let Some(m) = might {
            row = row.with("might", m);
        }
        assert!(items.push_row(row));
    }
    let mut mounts = TableBuilder::new(tables.schema("mounts").unwrap());
    for (id, speed) in [(1u32, 12.5), (2, 30.0)] {
        assert!(mounts.push_row(RowInput::new(()).with("id", id).with("speed", speed)));
    }
    src.with(
        "tables/items.cstbl",
        items.finish(&NoResolver).unwrap().into_bytes(),
    )
    .with(
        "tables/mounts.cstbl",
        mounts.finish(&NoResolver).unwrap().into_bytes(),
    )
}

fn item(id: i64, extra: &[(&str, Value)]) -> Value {
    let mut fields = vec![("id".to_owned(), Value::Int(id))];
    fields.extend(extra.iter().map(|(k, v)| ((*k).to_owned(), v.clone())));
    Value::View(View::new(fields))
}

/// A `derive_stats` character input (WLD-111): race, class, level, base stats, equipment, zone.
fn character(class: i64, level: i64, stats: &[(&str, f64)], equipment: &[(&str, Value)]) -> Value {
    Value::record([
        ("race", Value::Int(1)),
        ("class", Value::Int(class)),
        ("level", Value::Int(level)),
        (
            "stats",
            Value::map(stats.iter().map(|(k, v)| (*k, Value::Real(*v)))),
        ),
        (
            "equipment",
            Value::map(equipment.iter().map(|(k, v)| (*k, v.clone()))),
        ),
        ("zone", Value::Int(21)),
    ])
}

/// WLD-111's default `derive_stats` result for a level.
fn wld_111_default(level: i64) -> Value {
    #[allow(clippy::cast_precision_loss)]
    let l = level as f64;
    Value::record([
        ("hp_max", Value::Int(100 + 10 * (level - 1))),
        ("mp_max", Value::Int(50 + 5 * (level - 1))),
        ("attack_interval", Value::Real(1.5)),
        ("attack_reach", Value::Real(2.0)),
        ("attack_centre_limit", Value::Real(0.0)),
        (
            "values",
            Value::map([
                ("attack", Value::Real(10.0 + 2.0 * l)),
                ("defence", Value::Real(l)),
                ("accuracy", Value::Real(100.0)),
                ("evasion", Value::Real(100.0)),
            ]),
        ),
    ])
}

fn rgba(c: [i64; 4]) -> Value {
    Value::List(c.iter().map(|x| Value::Int(*x)).collect())
}

/// Loads a profile with these rule chunks (and no tables) for a side.
fn load_rules(chunks: &[(&str, &str)], side: Side) -> Result<(Profile, ScriptHost), ProfileRulesError> {
    let mut src = MemorySource::new().with("profile/profile.toml", manifest(&[]));
    for (path, text) in chunks {
        src = src.with(*path, *text);
    }
    load_profile(
        &src,
        &ProfileSchema::new(),
        &EngineTables::new(),
        side,
        common::config(),
    )
}

fn host(chunks: &[(&str, &str)], side: Side) -> ScriptHost {
    match load_rules(chunks, side) {
        Ok((_, h)) => h,
        Err(e) => panic!("load failed:\n{e}"),
    }
}

// ---------------------------------------------------------------------------------------------------------
// T-TBL-02 (TBL-010 to TBL-012, TBL-040, ARCH-055)

/// Derives stats from the column the profile added to an engine table (`items.might`) and the table it
/// added (`mounts.speed`).
const STATS_FROM_TABLES: &str = r#"
return {
    derive_stats = function(c)
        local might = 0
        for _, it in c.equipment do
            local row = tables.items:get(it.id)
            if row ~= nil then might += row.might end
        end
        local speed = 0
        if c.stats.mount ~= nil then
            local mount = tables.mounts:get(c.stats.mount)
            if mount ~= nil then speed = mount.speed end
        end
        return {
            hp_max = 100 + might * c.level,
            mp_max = 10,
            attack_interval = 1,
            attack_reach = 2,
            values = { might = might, speed = speed },
        }
    end,
}
"#;

#[test]
fn t_tbl_02_derive_stats_reads_an_added_column_and_an_added_table() {
    let src = source_with_tables().with("profile/rules/stats.luau", STATS_FROM_TABLES);
    // The program's flow: export check during the profile load, then the host from the kept chunks.
    let mut loader = RuleLoader::new(Side::Server)
        .with_config(common::config())
        .with_table_source(&src);
    let profile =
        Profile::load_with_rule_exports(&src, &ProfileSchema::new(), &engine_tables(), |p, f, b| {
            loader.exports(p, f, b)
        })
        .unwrap();
    assert_eq!(
        profile.tables().get("items").unwrap().origin,
        TableOrigin::Extended
    );
    assert_eq!(
        profile.tables().get("mounts").unwrap().origin,
        TableOrigin::Profile
    );
    assert_eq!(
        profile.rule_bindings().get("derive_stats").map(String::as_str),
        Some("profile/rules/stats.luau")
    );
    let chunks = loader.take_chunks();
    assert_eq!(chunks.len(), 1);
    let mut h = loader.load(&profile, &chunks).unwrap();
    assert!(h.is_scripted("derive_stats"));

    // A lamp (might 30) and mount 1 (speed 12.5).
    let lamp = character(1, 2, &[("mount", 1.0)], &[("right", item(7, &[]))]);
    assert_eq!(
        h.call("derive_stats", &[lamp]).unwrap(),
        Value::record([
            ("hp_max", Value::Int(160)),
            ("mp_max", Value::Int(10)),
            ("attack_interval", Value::Real(1.0)),
            ("attack_reach", Value::Real(2.0)),
            (
                "values",
                Value::map([("might", Value::Real(30.0)), ("speed", Value::Real(12.5))]),
            ),
        ])
    );
    // A rock (the added column's default, 0) and mount 2: other values from the same rule.
    let rock = character(1, 2, &[("mount", 2.0)], &[("right", item(3, &[]))]);
    let out = h.call("derive_stats", &[rock]).unwrap();
    assert_eq!(out.field("hp_max"), Some(Value::Int(100)));
    assert_eq!(
        out.field("values"),
        Some(Value::map([
            ("might", Value::Real(0.0)),
            ("speed", Value::Real(30.0))
        ]))
    );
    assert_eq!(h.consecutive_failures("derive_stats"), 0);
}

#[test]
fn t_tbl_02_one_step_load_wires_the_same_tables() {
    let src = source_with_tables().with("profile/rules/stats.luau", STATS_FROM_TABLES);
    let (profile, mut h) = load_profile(
        &src,
        &ProfileSchema::new(),
        &engine_tables(),
        Side::Server,
        common::config(),
    )
    .unwrap();
    assert_eq!(profile.rule_bindings().len(), 1);
    let c = character(1, 3, &[("mount", 1.0)], &[("left", item(7, &[]))]);
    assert_eq!(
        h.call("derive_stats", &[c]).unwrap().field("hp_max"),
        Some(Value::Int(190))
    );

    // `open_tables` gives the rules every effective table the release ships.
    let tables = open_tables(&profile, &src).unwrap();
    assert_eq!(tables.names(), ["items", "mounts"]);
}

#[test]
fn t_tbl_02_unknown_rule_export_fails_the_profile_load_naming_file_and_rule() {
    let src = source_with_tables()
        .with("profile/rules/stats.luau", STATS_FROM_TABLES)
        .with(
            "profile/rules/typo.luau",
            "return { derive_stat = function(c) return nil end }",
        );
    let e = load_profile(
        &src,
        &ProfileSchema::new(),
        &engine_tables(),
        Side::Server,
        common::config(),
    )
    .unwrap_err();
    let ProfileRulesError::Profile(e) = e else {
        panic!("expected a profile error, got {e}");
    };
    let msg = e.to_string();
    assert!(
        msg.contains("profile/rules/typo.luau") && msg.contains("derive_stat`"),
        "{msg}"
    );
    assert!(msg.contains("the engine defines no rule `derive_stat`"), "{msg}");
    // Only the bad file is reported.
    assert_eq!(e.problems.len(), 1, "{msg}");
}

#[test]
fn duplicate_and_malformed_exports_fail_the_profile_load_naming_file_and_rule() {
    let dup = "return { derive_stats = function(c) return nil end }";
    let msg = load_rules(
        &[("profile/rules/a.luau", dup), ("profile/rules/b/c.luau", dup)],
        Side::Server,
    )
    .unwrap_err()
    .to_string();
    assert!(
        msg.contains("profile/rules/b/c.luau")
            && msg.contains("derive_stats")
            && msg.contains("already exported by `profile/rules/a.luau`"),
        "{msg}"
    );

    let msg = load_rules(
        &[("profile/rules/a.luau", "return { derive_stats = 5 }")],
        Side::Server,
    )
    .unwrap_err()
    .to_string();
    assert!(
        msg.contains("profile/rules/a.luau") && msg.contains("rule `derive_stats` is number, not a function"),
        "{msg}"
    );

    for (src, needle) in [
        ("return 5", "the chunk returned number"),
        ("error('boom')", "boom"),
        ("return { [1] = function() end }", "a rule name must be a string"),
        ("local x = = 1", "profile/rules/a.luau"),
    ] {
        let msg = load_rules(&[("profile/rules/a.luau", src)], Side::Server)
            .unwrap_err()
            .to_string();
        assert!(
            msg.contains("profile/rules/a.luau") && msg.contains(needle),
            "{src}: {msg}"
        );
    }

    // Not UTF-8.
    let src = MemorySource::new()
        .with("profile/profile.toml", manifest(&[]))
        .with("profile/rules/a.luau", vec![0xff, 0xfe]);
    let msg = load_profile(
        &src,
        &ProfileSchema::new(),
        &EngineTables::new(),
        Side::Server,
        common::config(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        msg.contains("profile/rules/a.luau") && msg.contains("UTF-8"),
        "{msg}"
    );
}

#[test]
fn host_load_refuses_unknown_and_duplicate_exports_naming_file_and_rule() {
    // A program that bypasses the profile's export check still gets ARCH-055's errors from the host.
    let src = MemorySource::new().with("profile/profile.toml", manifest(&[]));
    let profile =
        Profile::load_with_rule_exports(&src, &ProfileSchema::new(), &EngineTables::new(), |_, _, _| {
            Ok(Vec::new())
        })
        .unwrap();
    let mut loader = RuleLoader::new(Side::Server).with_config(common::config());
    let dup = "return { derive_stats = function(c) return nil end }";
    let e = loader
        .load(
            &profile,
            &[
                ("profile/rules/a.luau", dup),
                ("profile/rules/b.luau", dup),
                ("profile/rules/c.luau", "return { nope = function() end }"),
            ],
        )
        .unwrap_err();
    assert!(e.problems.contains(&LoadProblem::DuplicateRule {
        file: "profile/rules/b.luau".into(),
        rule: "derive_stats".into(),
        first: "profile/rules/a.luau".into(),
    }));
    assert!(e.problems.contains(&LoadProblem::UnknownRule {
        file: "profile/rules/c.luau".into(),
        rule: "nope".into(),
    }));

    // Chunks must be rule assets.
    let e = loader
        .load(&profile, &[("profile/stats.luau", "return {}")])
        .unwrap_err();
    assert!(
        e.to_string().contains("profile/stats.luau: not a rule chunk"),
        "{e}"
    );
    assert!(is_rule_asset("profile/rules/x/y.luau"));
    assert!(!is_rule_asset("profile/rules/x.lua"));
}

#[test]
fn a_chunk_bound_at_profile_load_must_be_given_to_the_host() {
    let src = MemorySource::new()
        .with("profile/profile.toml", manifest(&[]))
        .with(
            "profile/rules/stats.luau",
            "return { derive_stats = function(c) return nil end }",
        );
    let mut loader = RuleLoader::new(Side::Server).with_config(common::config());
    let profile =
        Profile::load_with_rule_exports(&src, &ProfileSchema::new(), &EngineTables::new(), |p, f, b| {
            loader.exports(p, f, b)
        })
        .unwrap();
    let e = loader.load::<&str, &str>(&profile, &[]).unwrap_err();
    assert!(
        e.to_string()
            .contains("profile/rules/stats.luau: exported rule `derive_stats` at profile load"),
        "{e}"
    );
}

#[test]
fn a_table_built_against_an_old_schema_fails_the_rule_load() {
    // `items` compiled with the engine's schema, without the profile's `might` (TBL-012).
    let mut b = TableBuilder::new(&engine_items());
    assert!(
        b.push_row(
            RowInput::new(())
                .with("id", 1u32)
                .with("name", "x")
                .with("weight", 1.0)
        )
    );
    let src = source_with_tables()
        .with("tables/items.cstbl", b.finish(&NoResolver).unwrap().into_bytes())
        .with("profile/rules/stats.luau", STATS_FROM_TABLES);
    let msg = load_profile(
        &src,
        &ProfileSchema::new(),
        &engine_tables(),
        Side::Server,
        common::config(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        msg.contains("profile/rules/stats.luau") && msg.contains("rule tables") && msg.contains("items"),
        "{msg}"
    );
}

#[test]
fn chunk_level_code_can_read_tables_at_load() {
    let src = source_with_tables().with(
        "profile/rules/stats.luau",
        "local n = tables.mounts:count()
         return { derive_stats = function(c)
             return { hp_max = n, mp_max = 0, attack_interval = 1, attack_reach = 1, values = {} }
         end }",
    );
    let (_, mut h) = load_profile(
        &src,
        &ProfileSchema::new(),
        &engine_tables(),
        Side::Server,
        common::config(),
    )
    .unwrap();
    let out = h.call("derive_stats", &[character(1, 1, &[], &[])]).unwrap();
    assert_eq!(out.field("hp_max"), Some(Value::Int(2)));
}

// ---------------------------------------------------------------------------------------------------------
// derive_stats (WLD-111, ARCH-052)

#[test]
fn derive_stats_default_is_wld_111() {
    let mut h = host(&[], Side::Server);
    assert!(!h.is_scripted("derive_stats"));
    for class in [1, 2, 7] {
        for level in [1, 2, 10, 60, 83] {
            let out = h
                .call(
                    "derive_stats",
                    &[character(
                        class,
                        level,
                        &[("str", 50.0)],
                        &[("right", item(7, &[]))],
                    )],
                )
                .unwrap();
            assert_eq!(out, wld_111_default(level), "class {class} level {level}");
        }
    }
    // The spec's numbers, spelled out for level 10.
    let out = h.call("derive_stats", &[character(1, 10, &[], &[])]).unwrap();
    assert_eq!(out.field("hp_max"), Some(Value::Int(190)));
    assert_eq!(out.field("mp_max"), Some(Value::Int(95)));
    let values = out.field("values").unwrap();
    assert_eq!(values.field("attack"), Some(Value::Real(30.0)));
    assert_eq!(values.field("defence"), Some(Value::Real(10.0)));
    // The highest level the input type allows still gives a valid result.
    let out = h
        .call("derive_stats", &[character(1, i64::from(u16::MAX), &[], &[])])
        .unwrap();
    assert_eq!(out.field("hp_max"), Some(Value::Int(100 + 10 * 65_534)));
}

#[test]
fn derive_stats_script_result_is_used_when_valid() {
    let src = "return { derive_stats = function(c)
        return {
            hp_max = 1000 + c.class * 10 + c.level,
            mp_max = 0,
            attack_interval = 0.1,
            attack_reach = 100,
            values = { str = c.stats.str, attack = 7 },
        }
    end }";
    let mut h = host(&[("profile/rules/stats.luau", src)], Side::Server);
    assert!(h.is_scripted("derive_stats"));
    let out = h
        .call("derive_stats", &[character(3, 5, &[("str", 42.5)], &[])])
        .unwrap();
    assert_eq!(
        out,
        Value::record([
            ("hp_max", Value::Int(1035)),
            ("mp_max", Value::Int(0)),
            ("attack_interval", Value::Real(0.1)),
            ("attack_reach", Value::Real(100.0)),
            (
                "values",
                Value::map([("str", Value::Real(42.5)), ("attack", Value::Real(7.0))]),
            ),
        ])
    );
    assert_eq!(h.consecutive_failures("derive_stats"), 0);
}

#[test]
fn derive_stats_out_of_range_outputs_fall_back_to_the_default_and_are_logged() {
    // Each case returns a result valid but for one output.
    let cases = [
        ("hp_max = 0", "`hp_max`: 0 is out of range"),
        ("attack_interval = 0", "`attack_interval`: 0 is out of range"),
        ("attack_interval = 601", "`attack_interval`: 601 is out of range"),
        (
            "attack_centre_limit = -1",
            "`attack_centre_limit`: -1 is out of range",
        ),
        (
            "attack_centre_limit = 1001",
            "`attack_centre_limit`: 1001 is out of range",
        ),
        ("attack_reach = -1", "`attack_reach`: -1 is out of range"),
        ("mp_max = 4294967296", "`mp_max`: 4294967296 is out of range"),
        ("hp_max = 1.5", "`hp_max`"),
        ("values = too_many()", "more than 64 entries"),
        ("values = { [1] = 2 }", "map key: expected a string"),
        ("values = { x = 'a' }", "`values`: `x`"),
        ("extra = 1", "unknown field `extra`"),
    ];
    for (patch, needle) in cases {
        let src = format!(
            "local function too_many()
                 local t = {{}}
                 for i = 1, 65 do t['v' .. i] = i end
                 return t
             end
             return {{ derive_stats = function(c)
                 local r = {{ hp_max = 50, mp_max = 1, attack_interval = 1, attack_reach = 1, values = {{}} }}
                 r.{patch}
                 return r
             end }}"
        );
        let mut h = host(&[("profile/rules/stats.luau", &src)], Side::Server);
        with_logs(|logs| {
            let out = h.call("derive_stats", &[character(1, 4, &[], &[])]).unwrap();
            assert_eq!(out, wld_111_default(4), "{patch}");
            assert_eq!(
                logs.lines_with(&["rule script failed", "derive_stats", "invalid result", needle])
                    .len(),
                1,
                "{patch}: {}",
                logs.text()
            );
        });
        assert_eq!(h.consecutive_failures("derive_stats"), 1, "{patch}");
    }

    // The exactly-64-entry and boundary values pass.
    let src = "return { derive_stats = function(c)
        local v = {}
        for i = 1, 64 do v['v' .. i] = -i end
        return { hp_max = 1, mp_max = 4294967295, attack_interval = 600, attack_reach = 0, attack_centre_limit = 1000, values = v }
    end }";
    let mut h = host(&[("profile/rules/stats.luau", src)], Side::Server);
    let out = h.call("derive_stats", &[character(1, 4, &[], &[])]).unwrap();
    assert_eq!(out.field("hp_max"), Some(Value::Int(1)));
    assert_eq!(out.field("attack_interval"), Some(Value::Real(600.0)));
    assert_eq!(out.field("attack_centre_limit"), Some(Value::Real(1000.0)));
    assert_eq!(h.consecutive_failures("derive_stats"), 0);
}

#[test]
fn nested_rule_calls_reach_derive_stats_with_converted_inputs() {
    // weapon_visuals (client-side) cannot see derive_stats on the client, but on the server every rule
    // is in `rules`: here derive_stats is called from itself with a rebuilt character, once.
    let src = "return { derive_stats = function(c)
        if c.level == 1 then
            return { hp_max = 1, mp_max = 0, attack_interval = 1, attack_reach = 1, values = {} }
        end
        local inner = rules.derive_stats({ race = c.race, class = c.class, level = 1, stats = c.stats,
                                           equipment = c.equipment, zone = c.zone })
        return { hp_max = inner.hp_max + 1, mp_max = 0, attack_interval = 1, attack_reach = 1, values = {} }
    end }";
    let mut h = host(&[("profile/rules/stats.luau", src)], Side::Server);
    let out = h
        .call(
            "derive_stats",
            &[character(1, 9, &[("str", 1.0)], &[("right", item(7, &[]))])],
        )
        .unwrap();
    assert_eq!(out.field("hp_max"), Some(Value::Int(2)));
}

// ---------------------------------------------------------------------------------------------------------
// Sides (ARCH-054) and weapon_visuals (FXR-086)

const BOTH_RULES: &str = "return {
    derive_stats = function(c)
        return { hp_max = 9, mp_max = 9, attack_interval = 9, attack_reach = 9, values = {} }
    end,
    weapon_visuals = function(item)
        if item.id == 99 then return { trail_colour = { 1, 2, 3 } } end
        return { glow_effect = item.id + 1, trail_colour = { 255, 0, 0, 128 } }
    end,
}";

#[test]
fn the_client_loads_only_weapon_visuals_and_the_server_both() {
    let mut client = host(&[("profile/rules/all.luau", BOTH_RULES)], Side::Client);
    assert_eq!(client.side(), Side::Client);
    assert!(client.is_scripted("weapon_visuals"));
    assert!(!client.is_scripted("derive_stats"));
    assert_eq!(
        client.call("derive_stats", &[character(1, 1, &[], &[])]),
        Err(CallError::NotOnThisSide("derive_stats".into()))
    );
    assert_eq!(
        client.call("weapon_visuals", &[item(4, &[])]).unwrap(),
        Value::record([
            ("glow_effect", Value::Int(5)),
            ("trail_colour", rgba([255, 0, 0, 128]))
        ])
    );

    let mut server = host(&[("profile/rules/all.luau", BOTH_RULES)], Side::Server);
    assert!(server.is_scripted("weapon_visuals"));
    assert!(server.is_scripted("derive_stats"));
    assert_eq!(
        server
            .call("derive_stats", &[character(1, 1, &[], &[])])
            .unwrap()
            .field("hp_max"),
        Some(Value::Int(9))
    );

    // `rules` on the client holds only client-side rules.
    let src = "return { weapon_visuals = function(item)
        if rules.derive_stats ~= nil then error('server rule visible') end
        return {}
    end }";
    let mut client = host(&[("profile/rules/v.luau", src)], Side::Client);
    assert_eq!(
        client.call("weapon_visuals", &[item(1, &[])]).unwrap(),
        Value::record::<&str>([])
    );
    assert_eq!(client.consecutive_failures("weapon_visuals"), 0);
}

#[test]
fn weapon_visuals_default_returns_the_item_view_fields() {
    let mut h = host(&[], Side::Client);
    let lamp = item(
        7,
        &[
            ("glow_effect", Value::Int(12)),
            ("trail_colour", rgba([1, 2, 3, 4])),
            ("hit_effect", Value::Int(40)),
            // Other columns of the combined view, profile columns included, pass unchecked.
            ("name", Value::str("lamp")),
            ("might", Value::Int(30)),
        ],
    );
    assert_eq!(
        h.call("weapon_visuals", &[lamp]).unwrap(),
        Value::record([
            ("glow_effect", Value::Int(12)),
            ("trail_colour", rgba([1, 2, 3, 4])),
            ("hit_effect", Value::Int(40)),
        ])
    );
    // Null columns are absent.
    assert_eq!(
        h.call("weapon_visuals", &[item(3, &[("hit_effect", Value::Int(2))])])
            .unwrap(),
        Value::record([("hit_effect", Value::Int(2))])
    );
    // The view's checked fields are typed: a one-part colour is not an item view.
    let bad = Value::View(View::new([
        ("id", Value::Int(1)),
        ("trail_colour", Value::List(vec![Value::Int(1)])),
    ]));
    assert!(matches!(
        h.call("weapon_visuals", &[bad]),
        Err(CallError::BadInput { .. })
    ));
}

#[test]
fn weapon_visuals_invalid_script_result_falls_back_to_the_item_fields() {
    let mut h = host(&[("profile/rules/all.luau", BOTH_RULES)], Side::Client);
    with_logs(|logs| {
        let out = h
            .call("weapon_visuals", &[item(99, &[("glow_effect", Value::Int(3))])])
            .unwrap();
        assert_eq!(out, Value::record([("glow_effect", Value::Int(3))]));
        assert_eq!(
            logs.lines_with(&["rule script failed", "weapon_visuals", "exactly 4 required"])
                .len(),
            1,
            "{}",
            logs.text()
        );
    });
}

// ---------------------------------------------------------------------------------------------------------
// The mapping (ARCH-051, ARCH-054)

#[test]
fn engine_signatures_map_the_registry() {
    let sigs = engine_signatures().unwrap();
    let names: Vec<&str> = sigs.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        cs_profile::rules::engine_rules()
            .iter()
            .map(|rule| rule.name.as_str())
            .collect::<Vec<_>>()
    );
    let mut source = MemorySource::new().with(
        cs_profile::MANIFEST_ID,
        "name = 'test-rules'\nversion = '1.0.0'\nprofile_api = '1.7'\n",
    );
    for name in names {
        source.insert(
            format!("profile/rules/{name}.luau"),
            format!("return {{ {name} = function() end }}"),
        );
    }
    let (profile, _) = load_profile(
        &source,
        &ProfileSchema::new(),
        &EngineTables::new(),
        Side::Server,
        common::config(),
    )
    .unwrap();
    assert_eq!(profile.rule_bindings().len(), sigs.len());
    let derive = &sigs[0];
    assert!(!derive.client_side);
    assert!(sigs[1].client_side);
    assert_eq!(derive.inputs.len(), 1);
    let outputs: BTreeMap<&str, &ValueType> = derive.outputs.iter().map(|(n, t)| (n.as_str(), t)).collect();
    assert_eq!(outputs["hp_max"], &ValueType::int_range(1, u32::MAX.into()));
    assert_eq!(outputs["mp_max"], &ValueType::int_range(0, u32::MAX.into()));
    assert_eq!(outputs["attack_interval"], &ValueType::real_range(0.1, 600.0));
    assert_eq!(outputs["attack_reach"], &ValueType::real_range(0.0, 100.0));
    assert_eq!(
        outputs["attack_centre_limit"],
        &ValueType::optional(ValueType::real_range(0.0, 1_000.0))
    );
    assert_eq!(
        outputs["values"],
        &ValueType::map(ValueType::real_range(-f64::MAX, f64::MAX), 64)
    );
    let ValueType::Record(fields) = &derive.inputs[0].1 else {
        panic!("character is a record");
    };
    let fields: Vec<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        fields,
        [
            "race",
            "class",
            "level",
            "stats",
            "equipment",
            "zone",
            "hp",
            "statuses",
            "name",
            "money",
            "character_id",
            "bag_free",
            "base_stats",
            "skill_pages",
            "quest_events",
            "form",
            "states",
            "in_party",
            "party_leader",
            "points",
            "points_month",
            "title",
            "commander",
            "is_ruler",
            "in_enemy_home",
            "in_own_home",
            "war",
            "wars",
            "nation_events",
        ]
    );
    assert_eq!(sigs[1].inputs, vec![("item".to_owned(), item_view())]);
}

#[test]
fn registry_types_map_with_their_ranges() {
    assert_eq!(
        value_type(&RuleType::Integer { min: 3, max: 9 }),
        ValueType::int_range(3, 9)
    );
    assert_eq!(
        value_type(&RuleType::Number { min: 0.5, max: 2.0 }),
        ValueType::real_range(0.5, 2.0)
    );
    assert_eq!(
        value_type(&RuleType::Map {
            value: Box::new(RuleType::Rgba8),
            max_items: None
        }),
        ValueType::map(rgba8(), usize::MAX)
    );
    assert_eq!(value_type(&RuleType::EffectId { glow: true }), effect_id());
    assert_eq!(
        value_type(&RuleType::Optional {
            value: Box::new(RuleType::EffectId { glow: false })
        }),
        ValueType::optional(effect_id())
    );
    assert_eq!(
        value_type(&RuleType::Record {
            fields: vec![RuleField {
                name: "a".into(),
                ty: RuleType::ItemView
            }]
        }),
        ValueType::record(&[("a", item_view())])
    );
    assert!(check(&rgba8(), &rgba([0, 0, 0, 255])).is_ok());
    assert!(check(&rgba8(), &rgba([0, 0, 0, 256])).is_err());
    assert!(check(&rgba8(), &Value::List(vec![Value::Int(0); 3])).is_err());
    assert!(check(&effect_id(), &Value::Int(-1)).is_err());
    assert!(check(&effect_id(), &Value::Int(i64::from(u32::MAX))).is_ok());
}

#[test]
fn malformed_registry_entries_are_refused() {
    let base = engine_rule("derive_stats").unwrap().clone();
    let with_default = |name: &str, d: Option<RuleDefault>| {
        let mut r = base.clone();
        match d {
            Some(d) => {
                r.default.insert(name.into(), d);
            }
            None => {
                r.default.remove(name);
            }
        }
        signature(&r).unwrap_err()
    };
    assert!(with_default("hp_max", None).contains("output `hp_max` has no default"));
    assert!(
        with_default("bogus", Some(RuleDefault::Integer { value: 1 }))
            .contains("a default for unknown output `bogus`")
    );
    let e = with_default("hp_max", Some(RuleDefault::Integer { value: 0 }));
    assert!(e.contains("`hp_max`") && e.contains("out of range"), "{e}");
    let scaled = |input: &str, field: &str| RuleDefault::ScaledInteger {
        input: input.into(),
        field: field.into(),
        base: 1,
        factor: 1,
        origin: 0,
    };
    assert!(with_default("hp_max", Some(scaled("nobody", "level"))).contains("no input `nobody`"));
    assert!(
        with_default("hp_max", Some(scaled("character", "luck")))
            .contains("input `character` has no field `luck`")
    );
    assert!(
        with_default("hp_max", Some(scaled("character", "stats")))
            .contains("input `character.stats` is of type map of real, not an integer")
    );
    assert!(
        with_default(
            "hp_max",
            Some(RuleDefault::Map {
                values: BTreeMap::new()
            })
        )
        .contains("a map default cannot give a value of type integer")
    );
    assert!(
        with_default("values", Some(scaled("character", "level")))
            .contains("a scaled integer cannot give a value of type map of real")
    );
    let many = (0..65)
        .map(|i| (format!("v{i}"), RuleDefault::Number { value: 1.0 }))
        .collect();
    assert!(
        with_default("values", Some(RuleDefault::Map { values: many })).contains("65 entries; at most 64")
    );
}

#[test]
fn defaults_fit_their_values_to_the_output_types() {
    // An item whose view carries a malformed visual column: the default never returns an invalid result.
    let sig = signature(engine_rule("weapon_visuals").unwrap()).unwrap();
    let odd = Value::View(View::new([
        ("id", Value::Int(1)),
        ("glow_effect", Value::str("x")),
    ]));
    with_logs(|logs| {
        assert_eq!(sig.default.call(&[odd]), Value::record::<&str>([]));
        assert_eq!(
            logs.lines_with(&["weapon_visuals", "glow_effect", "neutral value"])
                .len(),
            1,
            "{}",
            logs.text()
        );
    });
    // A scaled default beyond the output's range is clamped into it.
    let mut r = engine_rule("derive_stats").unwrap().clone();
    r.default.insert(
        "mp_max".into(),
        RuleDefault::ScaledInteger {
            input: "character".into(),
            field: "level".into(),
            base: u32::MAX,
            factor: u32::MAX,
            origin: 0,
        },
    );
    let sig = signature(&r).unwrap();
    let out = sig.default.call(&[character(1, 9, &[], &[])]);
    assert_eq!(out.field("mp_max"), Some(Value::Int(i64::from(u32::MAX))));
}

#[test]
fn loader_tables_and_debug() {
    let tables: Arc<dyn TableSource> = Arc::new(cs_script::NoTables);
    let loader = RuleLoader::new(Side::Client).with_tables(tables);
    assert_eq!(loader.side(), Side::Client);
    assert!(loader.chunks().is_empty());
    assert!(format!("{loader:?}").contains("Client"));
}

// ---------------------------------------------------------------------------------------------------------
// The new value types (ARCH-055)

#[test]
fn maps_arrays_and_open_views_check() {
    let m = ValueType::map(ValueType::int_range(0, 9), 2);
    assert!(check(&m, &Value::map([("a", Value::Int(1)), ("b", Value::Int(9))])).is_ok());
    assert!(
        check(&m, &Value::map([("a", Value::Int(10))]))
            .unwrap_err()
            .contains("`a`")
    );
    let three = Value::map([("a", Value::Int(1)), ("b", Value::Int(1)), ("c", Value::Int(1))]);
    assert!(check(&m, &three).unwrap_err().contains("3 entries"));
    assert!(check(&m, &Value::record([("a", Value::Int(1))])).is_err());
    assert_eq!(m.describe(), "map of integer");
    assert_eq!(rgba8().describe(), "array of 4 integer");
    assert_eq!(item_view().describe(), "view");

    // An open view: declared fields checked, others free.
    let v = ValueType::OpenView(vec![("id".into(), ValueType::int_range(0, 5))]);
    assert!(
        check(
            &v,
            &Value::View(View::new([("id", Value::Int(1)), ("x", Value::str("y"))]))
        )
        .is_ok()
    );
    assert!(check(&v, &Value::View(View::new([("x", Value::str("y"))]))).is_err());
    assert!(check(&v, &Value::View(View::new([("id", Value::Int(6))]))).is_err());
    // A closed view refuses the same extra field.
    let closed = ValueType::view(&[("id", ValueType::int_range(0, 5))]);
    assert!(
        check(
            &closed,
            &Value::View(View::new([("id", Value::Int(1)), ("x", Value::str("y"))]))
        )
        .is_err()
    );

    assert_eq!(Value::map([("k", Value::Int(1))]).field("k"), Some(Value::Int(1)));
    assert_eq!(Value::map::<&str>([]).kind_name(), "map");
}

#[test]
fn t_iwn_06_tooltip_rule_signature_accepts_named_numeric_and_string_arguments() {
    let player = Value::View(View::new([
        ("name", Value::Str("Test viewer".into())),
        (
            "equipment",
            Value::map([("badge", item(91, &[("durability", Value::Int(25))]))]),
        ),
    ]));
    let ctx = Value::View(View::new([
        ("kind", Value::Enum("inventory".into())),
        ("player", player),
        ("worn", Value::Bool(true)),
    ]));
    // IWN-051 (Q-1038): the calling row's `part` is the third input.
    let args = [item(91, &[]), ctx, Value::Str("line25".into())];
    assert_eq!(
        host(&[], Side::Client).call("tooltip_extra", &args).unwrap(),
        Value::List(vec![])
    );

    let script = r#"
        return { tooltip_extra = function(item, ctx, part)
            if not ctx.worn or ctx.player.name ~= "Test viewer" or ctx.buy_price ~= nil or part ~= "line25" then
                error("unexpected context")
            end
            return {{
                text = "items.bonus",
                args = { value = ctx.player.equipment.badge.durability, label = "Badge", ratio = 1.25 },
                colour = 0xff112233,
                style = "body",
                align = "left",
            }}
        end }
    "#;
    let mut runtime = host(&[("profile/rules/tooltip.luau", script)], Side::Client);
    assert_eq!(
        runtime.call("tooltip_extra", &args).unwrap(),
        Value::List(vec![Value::record([
            ("text", Value::Str("items.bonus".into())),
            (
                "args",
                Value::map([
                    ("value", Value::Int(25)),
                    ("label", Value::Str("Badge".into())),
                    ("ratio", Value::Real(1.25)),
                ])
            ),
            ("colour", Value::Int(0xff11_2233)),
            ("style", Value::Str("body".into())),
            ("align", Value::Enum("left".into())),
        ])])
    );
}

fn entity(kind: &str) -> Value {
    Value::View(View::new([
        ("id", Value::Int(1)),
        ("kind", Value::enum_name(kind)),
        ("level", Value::Int(1)),
        ("nation", Value::Int(1)),
        ("hp_max", Value::Int(100)),
        ("mp", Value::Int(50)),
        ("mp_max", Value::Int(50)),
        ("zone", Value::Int(1)),
        ("gm", Value::Int(0)),
        ("protected", Value::Bool(false)),
        ("posture", Value::enum_name("standing")),
        ("stats", Value::map::<&str>([])),
        ("base_values", Value::map::<&str>([])),
    ]))
}

#[test]
fn isv_140_loot_owner_checks_both_tags_and_exact_ids() {
    let script = r#"
        return {
            loot_owner = function(npc, damage, entries)
                if damage == 0 then return nil end
                if damage == 1 then return {kind = "character", id = entries[1].id} end
                if damage == 2 then return {kind = "party", id = 9, representative = entries[1].id} end
                return {kind = "character", id = 9, representative = entries[1].id}
            end,
            drop_rate = function(npc, owner)
                return if owner.kind == "party" then owner.id else owner.nation
            end,
        }
    "#;
    let mut runtime = host(&[("profile/rules/owners.luau", script)], Side::Server);
    let large_id = Value::str("18446744073709551615");
    let call_owner = |runtime: &mut ScriptHost, damage, id| {
        let entries = Value::List(vec![Value::record([("id", id), ("damage", Value::Int(1))])]);
        runtime.call(
            "loot_owner",
            &[
                entity("monster"),
                Value::Int(damage),
                entries,
                Value::List(vec![]),
            ],
        )
    };
    assert_eq!(call_owner(&mut runtime, 0, large_id.clone()).unwrap(), Value::Nil);
    assert_eq!(
        call_owner(&mut runtime, 1, large_id.clone()).unwrap(),
        Value::record([("kind", Value::enum_name("character")), ("id", large_id.clone())])
    );
    assert_eq!(
        call_owner(&mut runtime, 2, large_id.clone()).unwrap(),
        Value::record([
            ("kind", Value::enum_name("party")),
            ("id", Value::Int(9)),
            ("representative", large_id.clone()),
        ])
    );
    with_logs(|logs| {
        assert_eq!(call_owner(&mut runtime, 3, large_id.clone()).unwrap(), Value::Nil);
        assert_eq!(
            logs.lines_with(&["loot_owner", "kind=character", "kind=party"])
                .len(),
            1
        );
    });
    let error = call_owner(&mut runtime, 1, Value::str("018")).unwrap_err();
    assert!(error.to_string().contains("canonical unsigned decimal ID"));
    for (kind, id, rate) in [
        ("character", large_id.clone(), 1.0),
        ("party", Value::Int(9), 9.0),
    ] {
        let owner = Value::record([
            ("kind", Value::enum_name(kind)),
            ("id", id),
            ("representative", large_id.clone()),
            ("nation", Value::Int(1)),
        ]);
        assert_eq!(
            runtime.call("drop_rate", &[entity("monster"), owner]).unwrap(),
            Value::Real(rate)
        );
    }
}

#[test]
fn t_skc_02_skill_tooltip_accepts_number_text_and_localized_name() {
    let script = r#"
        return { skill_tooltip = function(character, skill)
            return {{
                control = "cost",
                string = "skill.cost",
                args = { amount = skill.mp_cost, unit = "mp", name = { string = "skill.heal" } },
            }}
        end }
    "#;
    let mut runtime = host(&[("profile/rules/skill_tooltip.luau", script)], Side::Client);
    let skill = Value::View(View::new([
        ("id", Value::Int(1)),
        ("cast_time", Value::Real(0.5)),
        ("cooldown", Value::Real(2.0)),
        ("mp_cost", Value::Int(25)),
        ("hp_cost", Value::Int(0)),
        ("item_count", Value::Int(1)),
        ("flight_speed", Value::Real(0.0)),
    ]));
    assert_eq!(
        runtime.call("skill_tooltip", &[entity("player"), skill]).unwrap(),
        Value::List(vec![Value::record([
            ("control", Value::str("cost")),
            ("string", Value::str("skill.cost")),
            (
                "args",
                Value::map([
                    ("amount", Value::Int(25)),
                    ("unit", Value::str("mp")),
                    ("name", Value::record([("string", Value::str("skill.heal"))])),
                ])
            ),
        ])])
    );
}

#[test]
fn t_wld_16_character_maps_check_keys_values_and_total_size() {
    let script = r#"
        return { derive_stats = function(c)
            assert(c.skill_pages[15] == nil and c.quest_events[42] == nil)
            assert(c.quest_events["42"] == "done" and c.base_stats.free_skill_points == 0)
            if c.level == 2 then c.base_stats.strength = 100 end
            return { hp_max = c.skill_pages["15"] + c.base_stats.strength, mp_max = 0,
                     attack_interval = 1, attack_reach = 1, values = {} }
        end }
    "#;
    let mut runtime = host(&[("profile/rules/character_maps.luau", script)], Side::Server);
    let Value::Record(mut fields) = character(1, 1, &[], &[]) else {
        unreachable!()
    };
    let stats = [
        ("free_stat_points", Value::Int(0)),
        ("free_skill_points", Value::Int(0)),
        ("strength", Value::Int(10)),
    ];
    fields.insert("base_stats".into(), Value::View(View::new(stats.clone())));
    fields.insert("skill_pages".into(), Value::map([("15", Value::Int(4))]));
    fields.insert(
        "quest_events".into(),
        Value::map([("42", Value::enum_name("done"))]),
    );
    let result = runtime
        .call("derive_stats", &[Value::Record(fields.clone())])
        .unwrap();
    assert_eq!(result.field("hp_max"), Some(Value::Int(14)));
    with_logs(|logs| {
        let mut mutation = fields.clone();
        mutation.insert("level".into(), Value::Int(2));
        assert_eq!(
            runtime.call("derive_stats", &[Value::Record(mutation)]).unwrap(),
            wld_111_default(2)
        );
        assert_eq!(logs.lines_with(&["derive_stats", "read-only"]).len(), 1);
    });

    let mut wrong_stats = stats.clone();
    wrong_stats[2].1 = Value::str("10");
    let many_stats = stats
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .chain((0..256).map(|i| (format!("stat{i}"), Value::Int(i))));
    for (field, value, message) in [
        ("skill_pages", Value::map([("015", Value::Int(4))]), "canonical"),
        ("skill_pages", Value::map([("16", Value::Int(4))]), "out of range"),
        (
            "quest_events",
            Value::map([("4294967296", Value::enum_name("done"))]),
            "out of range",
        ),
        (
            "quest_events",
            Value::map([("42", Value::str("bogus"))]),
            "enum name",
        ),
        ("base_stats", Value::View(View::new(wrong_stats)), "strength"),
        (
            "base_stats",
            Value::View(View::new(many_stats)),
            "259 entries; at most 258",
        ),
    ] {
        let mut invalid = fields.clone();
        invalid.insert(field.into(), value);
        let error = runtime
            .call("derive_stats", &[Value::Record(invalid)])
            .unwrap_err()
            .to_string();
        assert!(error.contains(field) && error.contains(message), "{error}");
    }
}

#[test]
fn alternatives_use_first_in_range_branch_without_clamping() {
    use cs_script::{DefaultRule, RuleSignature};
    let ty = ValueType::OneOf(vec![ValueType::real_range(0.0, 2.0), ValueType::int_range(1, 9)]);
    let sig = RuleSignature::new(
        "choice",
        &[("n", ValueType::int())],
        ty.clone(),
        DefaultRule::constant(Value::Nil),
    );
    let mut runtime = common::host(
        &[("choice.luau", "return {choice = function(n) return n end}")],
        vec![sig],
    );
    assert_eq!(
        runtime.call("choice", &[Value::Int(1)]).unwrap(),
        Value::Real(1.0)
    );
    assert_eq!(runtime.call("choice", &[Value::Int(9)]).unwrap(), Value::Int(9));
    with_logs(|logs| {
        assert_eq!(runtime.call("choice", &[Value::Int(10)]).unwrap(), Value::Nil);
        assert_eq!(logs.lines_with(&["one of", "real", "integer 1..=9"]).len(), 1);
    });

    let mut rule = cs_profile::rules::RuleSignature {
        name: "choice".into(),
        client_side: false,
        inputs: vec![RuleField {
            name: "n".into(),
            ty: RuleType::Integer { min: 0, max: 9 },
        }],
        outputs: vec![RuleField {
            name: "result".into(),
            ty: RuleType::OneOf {
                variants: vec![
                    RuleType::Number { min: 0.0, max: 2.0 },
                    RuleType::Integer { min: 1, max: 9 },
                ],
            },
        }],
        default: BTreeMap::from([("result".into(), RuleDefault::Argument { input: "n".into() })]),
    };
    let sig = signature(&rule).unwrap();
    assert_eq!(sig.result_type(), ty);
    assert_eq!(sig.default.call(&[Value::Int(1)]), Value::Real(1.0));
    assert_eq!(sig.default.call(&[Value::Int(9)]), Value::Int(9));
    rule.default
        .insert("result".into(), RuleDefault::Integer { value: 9 });
    assert_eq!(signature(&rule).unwrap().default.call(&[]), Value::Int(9));
}

#[test]
fn decimal_ids_check_both_luau_and_rust_values() {
    use cs_script::{DefaultRule, RuleSignature};
    let ty = ValueType::DecimalId {
        min: "9".into(),
        max: "340282366920938463463374607431768211456".into(),
    };
    let echo = RuleSignature::new(
        "echo",
        &[("id", ty.clone())],
        ty.clone(),
        DefaultRule::constant(Value::Nil),
    );
    let inbound = RuleSignature::new(
        "inbound",
        &[("id", ValueType::string())],
        ty.clone(),
        DefaultRule::constant(Value::Nil),
    );
    let result = RuleSignature::new(
        "result",
        &[("id", ValueType::string())],
        ty,
        DefaultRule::constant(Value::Nil),
    );
    let script = r#"
        return {
            echo = function(id) return id end,
            inbound = function(id) return rules.echo(id) end,
            result = function(id) return if id == "number" then 9 else id
            end,
        }
    "#;
    let mut runtime = common::host_with(
        &[("ids.luau", script)],
        vec![echo, inbound, result],
        common::options().with_config(cs_script::ScriptConfig {
            disable_after: 20,
            ..common::config()
        }),
    );
    for valid in ["9", "10", "340282366920938463463374607431768211456"] {
        for rule in ["echo", "inbound", "result"] {
            assert_eq!(
                runtime.call(rule, &[Value::str(valid)]).unwrap(),
                Value::str(valid)
            );
        }
    }
    for invalid in [
        "",
        "8",
        "09",
        "+9",
        "-9",
        "9.0",
        " 9",
        "９",
        "340282366920938463463374607431768211457",
        "number",
    ] {
        let value = Value::str(invalid);
        assert!(
            runtime.call("echo", std::slice::from_ref(&value)).is_err(),
            "{invalid:?}"
        );
        for rule in ["inbound", "result"] {
            assert_eq!(
                runtime.call(rule, std::slice::from_ref(&value)).unwrap(),
                Value::Nil,
                "{invalid:?}"
            );
        }
    }
}

#[test]
fn maps_validate_luau_arguments_and_results() {
    use cs_script::{DefaultRule, RuleSignature};
    let keyed = ValueType::KeyedMap {
        key: Box::new(ValueType::int_range(-1, 2)),
        value: Box::new(ValueType::Bool),
        max_items: 2,
    };
    let named = ValueType::NamedMap {
        fields: vec![("label".into(), ValueType::string())],
        value: Box::new(ValueType::int_range(0, 9)),
        max_items: 2,
    };
    let sigs = [("keyed", keyed), ("named", named)]
        .into_iter()
        .flat_map(|(name, ty)| {
            let fallback = DefaultRule::constant(Value::Nil);
            [
                RuleSignature::new(
                    &format!("{name}_echo"),
                    &[("map", ty.clone())],
                    ty.clone(),
                    fallback.clone(),
                ),
                RuleSignature::new(
                    name,
                    &[("case", ValueType::int()), ("nested", ValueType::Bool)],
                    ty,
                    fallback,
                ),
            ]
        })
        .collect();
    let script = r#"
        return {
            keyed_echo = function(m) return m end,
            named_echo = function(m) return m end,
            keyed = function(case, nested)
                local m = ({
                    {["-1"] = true, ["2"] = false}, {["01"] = true}, {["3"] = true},
                    {[1] = true}, {["-1"] = true, ["0"] = true, ["1"] = true},
                    {["-0"] = true}, {["+1"] = true}, {["1"] = 1},
                })[case]
                return if nested then rules.keyed_echo(m) else m
            end,
            named = function(case, nested)
                local m = ({
                    {label = "hello", score = 4}, {label = "hello", score = "4"},
                    {label = "hello", score = 4, extra = 9}, {score = 4}, {label = 1},
                })[case]
                return if nested then rules.named_echo(m) else m
            end,
        }
    "#;
    let mut runtime = common::host(&[("maps.luau", script)], sigs);
    let named = Value::View(View::new([
        ("label", Value::str("hello")),
        ("score", Value::Int(4)),
    ]));
    let keyed = Value::map([("-1", Value::Bool(true)), ("2", Value::Bool(false))]);
    for (rule, value, cases) in [("keyed", keyed, 8), ("named", named, 5)] {
        for nested in [false, true] {
            assert_eq!(
                runtime.call(rule, &[Value::Int(1), Value::Bool(nested)]).unwrap(),
                value
            );
            for case in 2..=cases {
                assert_eq!(
                    runtime
                        .call(rule, &[Value::Int(case), Value::Bool(nested)])
                        .unwrap(),
                    Value::Nil,
                    "{rule}, case {case}, nested {nested}"
                );
            }
        }
    }
}

#[test]
fn war_121_integer_map_keys_are_sparse_and_read_only_in_luau() {
    use cs_script::{DefaultRule, RuleSignature};

    let keyed = ValueType::KeyedMap {
        key: Box::new(ValueType::int_range(1, u16::MAX.into())),
        value: Box::new(ValueType::Bool),
        max_items: 2,
    };
    let signatures = ["read_map", "write_map"]
        .into_iter()
        .map(|name| {
            RuleSignature::new(
                name,
                &[("map", keyed.clone())],
                ValueType::int(),
                DefaultRule::constant(Value::Int(-1)),
            )
        })
        .collect();
    let mut runtime = common::host(
        &[(
            "map.luau",
            r#"return {
                read_map = function(map)
                    if map[7] and map[65535] and map[8] == nil and map["7"] == nil then
                        return 1
                    end
                    return 0
                end,
                write_map = function(map)
                    map[7] = false
                    return 1
                end,
            }"#,
        )],
        signatures,
    );
    let map = [Value::int_map([
        (7, Value::Bool(true)),
        (65535, Value::Bool(true)),
    ])];
    assert_eq!(runtime.call("read_map", &map).unwrap(), Value::Int(1));
    assert_eq!(runtime.call("write_map", &map).unwrap(), Value::Int(-1));
    assert!(check(&keyed, &Value::int_map([(65536, Value::Bool(true))])).is_err());
}

#[test]
fn registry_defaults_compile_tagged_records_and_typed_maps() {
    let decimal = RuleType::DecimalId {
        min: "1".into(),
        max: u64::MAX.to_string(),
    };
    let field = |name: &str, ty| RuleField {
        name: name.into(),
        ty,
    };
    let tag = |kind: &str| RuleType::Enum {
        values: vec![kind.into()],
    };
    let name = |value: &str| RuleDefault::Name { value: value.into() };
    let owner_type = |kind| RuleType::Record {
        fields: vec![field("kind", tag(kind)), field("id", decimal.clone())],
    };
    let mut rule = cs_profile::rules::RuleSignature {
        name: "default_value".into(),
        client_side: false,
        inputs: vec![],
        outputs: vec![field(
            "owner",
            RuleType::OneOf {
                variants: vec![owner_type("character"), owner_type("party")],
            },
        )],
        default: BTreeMap::from([(
            "owner".into(),
            RuleDefault::Record {
                fields: BTreeMap::from([
                    ("kind".into(), name("party")),
                    ("id".into(), name("18446744073709551615")),
                ]),
            },
        )]),
    };
    let sig = signature(&rule).unwrap();
    let result = sig.default.call(&[]);
    assert_eq!(result.field("kind"), Some(Value::enum_name("party")));
    assert_eq!(result.field("id"), Some(Value::str("18446744073709551615")));
    assert!(check(&sig.result_type(), &result).is_ok());

    rule.outputs = vec![field(
        "values",
        RuleType::KeyedMap {
            key: Box::new(decimal),
            value: Box::new(RuleType::Bool),
            max_items: Some(1),
        },
    )];
    for key in ["1", "01"] {
        rule.default = BTreeMap::from([(
            "values".into(),
            RuleDefault::Map {
                values: BTreeMap::from([(key.into(), RuleDefault::Bool { value: true })]),
            },
        )]);
        if key == "1" {
            assert_eq!(
                signature(&rule).unwrap().default.call(&[]),
                Value::map([("1", Value::Bool(true))])
            );
        } else {
            assert!(signature(&rule).unwrap_err().contains("map key `01`"));
        }
    }
    rule.outputs = vec![field(
        "values",
        RuleType::NamedMap {
            fields: vec![field("kind", tag("base"))],
            value: Box::new(RuleType::Integer { min: 0, max: 9 }),
            max_items: 2,
        },
    )];
    rule.default = BTreeMap::from([(
        "values".into(),
        RuleDefault::Map {
            values: BTreeMap::from([
                ("kind".into(), name("base")),
                ("score".into(), RuleDefault::Integer { value: 1 }),
            ]),
        },
    )]);
    assert_eq!(
        signature(&rule).unwrap().default.call(&[]),
        Value::View(View::new([
            ("kind", Value::enum_name("base")),
            ("score", Value::Int(1)),
        ]))
    );
}

#[test]
fn inp_064_scalar_attack_distance_clamps_or_falls_back() {
    let attacker = Value::View(cs_script::View::new([
        ("radius", Value::Real(1.0)),
        ("form", Value::Int(7)),
        (
            "hands",
            Value::record([("right", Value::Int(17)), ("left", Value::Nil)]),
        ),
        (
            "inventory_hands",
            Value::record([("right", Value::Int(23)), ("left", Value::Int(29))]),
        ),
        ("form_siege", Value::Bool(true)),
        (
            "equipment",
            Value::map([("right", Value::record([("id", Value::Int(23))]))]),
        ),
    ]));
    let target = Value::View(cs_script::View::new([
        ("radius", Value::Real(100.0)),
        ("template", Value::record([("marker_class", Value::Int(3))])),
    ]));
    let inputs = [attacker, target];
    let path = "profile/rules/distance.luau";
    for (expression, expected) in [
        ("-1", Value::Real(0.0)),
        ("100.25", Value::Real(100.0)),
        ("1/0", Value::Real(100.0)),
        ("-1/0", Value::Real(0.0)),
        ("0/0", Value::Nil),
        ("'20'", Value::Nil),
        ("{}", Value::Nil),
        ("nil", Value::Nil),
        (
            "a.hands.right + a.inventory_hands.left + t.template.marker_class + a.equipment.right.id + a.radius",
            Value::Real(73.0),
        ),
    ] {
        let script = format!(
            "return {{ attack_distance = function(a,t)
            assert(a.form == 7 and a.form_siege and a.hands.left == nil and t.radius == 100)
            return {expression}
        end }}"
        );
        let mut host = host(&[(path, &script)], Side::Client);
        assert_eq!(
            host.call("attack_distance", &inputs).unwrap(),
            expected,
            "{expression}"
        );
    }
}
