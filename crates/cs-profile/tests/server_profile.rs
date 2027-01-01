//! Profile portions of T-ARCH-04, T-SES-03, T-CHA-01 to T-CHA-03, T-WLD-01, T-WLD-02 and T-WLD-05.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use common::manifest;
use cs_formats::table::{IntType, NoResolver, RowInput, ScalarType, TableBuilder, Value};
use cs_profile::engine::{engine_tables, profile_schema, server};
use cs_profile::{
    EffectiveTables, LoadError, MANIFEST_ID, MemorySource, Origin, Profile, ProfileValue, ValueProblem,
    ValueType,
};

fn load(source: &MemorySource) -> Result<Profile, LoadError> {
    Profile::load(source, &profile_schema().unwrap(), &engine_tables().unwrap())
}

#[test]
fn t_tst_041_damage_level_max_default_override_and_bounds() {
    let source = MemorySource::new().with(MANIFEST_ID, manifest("3.0", &[], &[]));
    assert_eq!(load(&source).unwrap().int(server::DAMAGE_LEVEL_MAX), Some(10));
    let with = |value: &str| {
        MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &["check"], &[]))
            .with("profile/check.toml", format!("damage_level_max = {value}"))
    };
    for value in [1, 11, 1_000] {
        let profile = load(&with(&value.to_string())).unwrap();
        assert_eq!(profile.int(server::DAMAGE_LEVEL_MAX), Some(value));
    }
    for value in ["0", "1001", "'10'"] {
        let error = load(&with(value)).unwrap_err().to_string();
        assert!(error.contains("damage_level_max"), "{error}");
    }
}

/// TST-041 (Q-2652): `check.damage_skip_zones` is at most 32 zone IDs, none by default, in `profile/check.toml`.
#[test]
fn t_tst_041_damage_skip_zones_default_list_and_bounds() {
    let source = MemorySource::new().with(MANIFEST_ID, manifest("3.0", &[], &[]));
    assert_eq!(
        load(&source).unwrap().get(server::DAMAGE_SKIP_ZONES),
        Some(&ProfileValue::List(Vec::new()))
    );
    let with = |value: &str| {
        MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &["check"], &[]))
            .with("profile/check.toml", format!("damage_skip_zones = {value}"))
    };
    let profile = load(&with("[21, 65535]")).unwrap();
    assert_eq!(
        profile.get(server::DAMAGE_SKIP_ZONES),
        Some(&ProfileValue::List(vec![21.into(), 65_535.into()]))
    );
    let many = format!("[{}]", vec!["1"; 33].join(", "));
    for value in ["[65536]", "[-1]", "21", many.as_str()] {
        let error = load(&with(value)).unwrap_err().to_string();
        assert!(error.contains("damage_skip_zones"), "{value}: {error}");
    }
}

/// ROM-003 (Q-2651): the event room keys live in `profile/room_events.toml`, with their defaults and ranges.
#[test]
fn t_rom_003_room_event_keys_defaults_file_and_bounds() {
    let schema = profile_schema().unwrap();
    let defaults = load(&MemorySource::new().with(MANIFEST_ID, manifest("3.0", &[], &[]))).unwrap();
    for (key, min, max, default) in [
        (server::ROOM_EVENTS_MAX, 1, 250, 60),
        (server::ROOM_EVENTS_EMPTY_SECONDS, 1, 3_600, 60),
        (server::ROOM_EVENTS_OPEN_PER_SECOND, 1, 60, 4),
    ] {
        let entry = schema.entry(key).unwrap();
        assert_eq!(entry.file(), "profile/room_events.toml", "{key}");
        assert_eq!(entry.ty, ValueType::int(min, max), "{key}");
        assert_eq!(defaults.int(key), Some(default), "{key}");
        let name = key.trim_start_matches("room_events.");
        let with = |value: i64| {
            MemorySource::new()
                .with(MANIFEST_ID, manifest("3.0", &["room_events"], &[]))
                .with("profile/room_events.toml", format!("{name} = {value}"))
        };
        for value in [min, max] {
            assert_eq!(load(&with(value)).unwrap().int(key), Some(value), "{key}");
        }
        for value in [min - 1, max + 1] {
            assert!(load(&with(value)).is_err(), "{key} = {value}");
        }
    }
}

/// ROM-010, ROM-011 (Q-2653): `[[room_event]]` and `schedule` in `profile/room_events.toml`: none by default; a
/// full row loads; a row missing a required field, of an unknown style, with three nations or with a bracket that is not
/// a pair is refused.
#[test]
fn rom_010_room_events_and_schedule_load_and_refuse_bad_rows() {
    use cs_profile::engine::room_events::{EVENTS, SCHEDULE};
    let defaults = load(&MemorySource::new().with(MANIFEST_ID, manifest("3.0", &[], &[]))).unwrap();
    assert_eq!(defaults.get(EVENTS), Some(&ProfileValue::List(Vec::new())));
    assert_eq!(defaults.get(SCHEDULE), Some(&ProfileValue::List(Vec::new())));
    let row = |fields: &str| {
        MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &["room_events"], &[]))
            .with(
                "profile/room_events.toml",
                format!("schedule = [{{ event = 4, weekdays = [0, 6], start = '20:30' }}]\n[[room_event]]\n{fields}"),
            )
    };
    let full = "id = 4\nname = 'event.border'\nzone = 30\nstyle = 'teams'\nnations = [1, 2]\n\
                brackets = [[35, 59], [60, 83]]\ndecide = ['boss', 'score']\nteam_min = 2\nteam_max = 8\n\
                rooms = 20\nsign_up_seconds = 300\nminutes = 30\nresult_seconds = 20\nparty = true\n\
                respawn_seconds = 10\nrejoin = true\nonly_rooms = true\nboss = [900]\nkill_score = 1\n\
                npc_score = [{ template = 901, score = 10 }]\ncost_percent = { won = 0, lost = 5 }\n\
                notices = { start = 'event.start', won = 'event.won' }\nparty_only = false\nmin_points = 100\n\
                sign_up_ends_when_full = true\nalways_open = false\n\
                stages = [{ team_kills = { nation = 1, count = 4 }, spawn = 2, respawn = { nation = 1, position = [1.0, 0.0, 2.0] } }]\n";
    let profile = load(&row(full)).unwrap();
    let Some(ProfileValue::List(events)) = profile.get(EVENTS) else {
        panic!("no events");
    };
    assert_eq!(events.len(), 1);
    let Some(ProfileValue::List(schedule)) = profile.get(SCHEDULE) else {
        panic!("no schedule");
    };
    assert_eq!(schedule.len(), 1);
    for bad in [
        full.replace("zone = 30\n", ""),
        full.replace("style = 'teams'", "style = 'solo'"),
        full.replace("nations = [1, 2]", "nations = [1, 2, 3]"),
        full.replace("[[35, 59], [60, 83]]", "[[35, 59, 60]]"),
        full.replace("team_max = 8", "team_max = 65"),
        full.replace("rooms = 20", "rooms = 251"),
    ] {
        assert!(load(&row(&bad)).is_err(), "{bad}");
    }
}

#[test]
fn t_arch_04_server_scalar_key_defaults_types_and_bounds() {
    let schema = profile_schema().unwrap();
    let defaults = load(&MemorySource::new().with(MANIFEST_ID, manifest("3.0", &[], &[]))).unwrap();
    for (key, min, max, default) in [
        ("characters.delete_max_level", 0, 65_535, 0),
        ("characters.name_hold_days", 0, 65_535, 7),
        ("characters.purge_days", 0, 65_535, 30),
        ("social.pending_days", 0, 65_535, 30),
        ("logout.combat_delay", 0, 65_535, 0),
        ("move.broadcast_rate", 1, 120, 10),
        ("move.suspect_count", 1, 65_535, 5),
        ("interest.radius", 1, 4, 1),
        ("chat.shout_mp_percent", 0, 100, 0),
        ("chat.max_bytes", 1, 512, 512),
    ] {
        let entry = schema.entry(key).unwrap();
        assert_eq!(entry.ty, ValueType::int(min, max), "{key}");
        assert_eq!(defaults.int(key), Some(default), "{key}");
        for value in [min, max] {
            assert!(entry.ty.from_toml(&toml::Value::Integer(value)).is_ok(), "{key}");
        }
        for value in [min - 1, max + 1] {
            assert!(
                matches!(
                    entry.ty.from_toml(&toml::Value::Integer(value)),
                    Err(ValueProblem::OutOfRange { .. })
                ),
                "{key}"
            );
        }
        assert!(
            matches!(
                entry.ty.from_toml(&toml::Value::Float(1.0)),
                Err(ValueProblem::WrongType { .. })
            ),
            "{key}"
        );
    }
    for (key, min, max, default) in [
        ("move.tolerance", 1.0, 2.0, 1.2),
        ("move.slack", 0.0, 10.0, 0.5),
        ("move.height_tolerance", 0.0, 10.0, 2.0),
        ("move.fall_time", 0.0, 30.0, 3.0),
        ("move.report_interval", 0.05, 2.0, 0.1),
        ("move.window", 0.0, 30.0, 3.0),
        ("move.window_tolerance", 1.0, 2.0, 1.1),
        ("move.window_jitter", 0.0, 2.0, 0.25),
        ("move.speed_grace", 0.0, 10.0, 1.0),
        ("move.stall_allowance", 0.0, 10.0, 2.0),
        ("move.suspect_window", 0.001, 60.0, 10.0),
        ("move.suspect_grace", 0.0, 10.0, 1.0),
        ("interest.region_size", 8.0, 512.0, 48.0),
        ("chat.say_range", 0.0, 1000.0, 0.0),
    ] {
        let entry = schema.entry(key).unwrap();
        assert_eq!(entry.ty, ValueType::float(min, max), "{key}");
        assert_eq!(defaults.float(key), Some(default), "{key}");
        for value in [min, max] {
            assert!(entry.ty.from_toml(&toml::Value::Float(value)).is_ok(), "{key}");
        }
        for value in [min - 0.001, max + 0.001] {
            assert!(
                matches!(
                    entry.ty.from_toml(&toml::Value::Float(value)),
                    Err(ValueProblem::OutOfRange { .. })
                ),
                "{key}"
            );
        }
        assert!(
            matches!(
                entry.ty.from_toml(&toml::Value::Boolean(true)),
                Err(ValueProblem::WrongType { .. })
            ),
            "{key}"
        );
    }
    for (key, default) in [
        ("characters.delete", true),
        ("move.suspect_kick", false),
        ("gm.start_invisible", false),
        ("level.cap_at_row", false),
        ("level.single_step", false),
        ("level.skip_pending_rewards", false),
        ("npc.move_on_failed_chase", false),
        ("npc.reserve_chase_slots", false),
    ] {
        let entry = schema.entry(key).unwrap();
        assert_eq!(entry.ty, ValueType::Bool, "{key}");
        assert_eq!(defaults.bool(key), Some(default), "{key}");
        for value in [true, false] {
            assert!(entry.ty.from_toml(&toml::Value::Boolean(value)).is_ok(), "{key}");
        }
        assert!(
            matches!(
                entry.ty.from_toml(&toml::Value::Integer(1)),
                Err(ValueProblem::WrongType { .. })
            ),
            "{key}"
        );
    }
    let scope = &schema.entry("chat.shout_scope").unwrap().ty;
    assert_eq!(scope, &ValueType::enumeration(&["zone", "interest"]));
    assert_eq!(defaults.str("chat.shout_scope"), Some("zone"));
    for value in ["zone", "interest"] {
        assert!(scope.accept(value.into()).is_ok());
    }
    assert!(matches!(
        scope.accept("world".into()),
        Err(ValueProblem::UnknownName { .. })
    ));
    assert!(matches!(
        scope.accept(true.into()),
        Err(ValueProblem::WrongType { .. })
    ));
}

#[test]
fn t_cha_03_start_records_load_with_optional_position() {
    let source = MemorySource::new().with(MANIFEST_ID, manifest("3.0", &["characters"], &[]));
    let no_start = load(&source.clone().with("profile/characters.toml", "")).unwrap();
    assert_eq!(no_start.list("characters.start"), Some([].as_slice()));
    let file = "profile/characters.toml";
    let profile = load(&source.clone().with(
        file,
        "[[start]]\nnation=1\nzone=65535\nposition=[-5, 1.25]\n[[start]]\nnation=255\nzone=1",
    ))
    .unwrap();
    let Some([ProfileValue::Record(first), ProfileValue::Record(second)]) = profile.list("characters.start")
    else {
        panic!("expected two start records");
    };
    assert_eq!(first.get("nation"), Some(&1.into()));
    assert_eq!(first.get("zone"), Some(&65_535.into()));
    assert_eq!(first.get("position"), Some(&vec![-5.0, 1.25].into()));
    assert!(!second.contains_key("position"));

    let list = |count| {
        let records: Vec<_> = (1..=count)
            .map(|nation| format!("{{ nation = {nation}, zone = 1 }}"))
            .collect();
        format!("start = [{}]", records.join(", "))
    };
    assert!(load(&source.clone().with(file, list(8))).is_ok());
    for (input, error) in [
        (list(9), "must be 0 to 8"),
        ("start = 'wrong'".into(), "wrong type"),
        ("start = [1]".into(), "wrong type"),
        ("start = [{nation=1}]".into(), "missing required field `zone`"),
        ("start = [{nation=256, zone=1}]".into(), "field `nation`"),
        ("start = [{nation=1, zone=65536}]".into(), "field `zone`"),
        ("start = [{nation=1, zone=0}]".into(), "field `zone`"),
        (
            "start = [{nation=1, zone=1, position=[2]}]".into(),
            "must be 2 to 2",
        ),
        (
            "start = [{nation=1, zone=1, position=[2, inf]}]".into(),
            "not a finite number",
        ),
        (
            "start = [{nation=1, zone=1, heading=2}]".into(),
            "unknown field `heading`",
        ),
        (
            "start = [{nation=1, zone=1}, {nation=1, zone=4}]".into(),
            "duplicate starting nation",
        ),
    ] {
        let message = load(&source.clone().with(file, input)).unwrap_err().to_string();
        for required in [file, "key `start", error] {
            assert!(message.contains(required), "{message}");
        }
    }
}

fn build(tables: &EffectiveTables, name: &str, rows: impl IntoIterator<Item = RowInput<()>>) -> Vec<u8> {
    let mut builder = TableBuilder::new(tables.schema(name).unwrap());
    for row in rows {
        assert!(builder.push_row(row), "{:?}", builder.errors());
    }
    builder.finish(&NoResolver).unwrap().into_bytes()
}

fn stat(id: u32, key: &str) -> RowInput<()> {
    RowInput::new(()).with("id", id).with("key", key)
}

#[test]
fn t_cha_03_stats_schema_and_row_invariants() {
    let tables = EffectiveTables::engine_only(&engine_tables().unwrap());
    let schema = tables.schema(server::STATS).unwrap();
    assert_eq!(
        schema
            .columns()
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["id", "key", "bonus"]
    );
    assert_eq!(
        schema.key_column().ty.item(),
        &ScalarType::Int {
            ty: IntType::U32,
            min: Some(1),
            max: Some(65_535),
        }
    );
    assert_eq!(
        schema.column("key").unwrap().ty.item(),
        &ScalarType::String { max_len: 32 }
    );
    let bonus = schema.column("bonus").unwrap();
    assert!(bonus.nullable && !bonus.key);
    assert_eq!(bonus.ty.item(), &ScalarType::int(IntType::U16));
    for row in [stat(0, "base"), stat(65_536, "base"), stat(1, &"a".repeat(33))] {
        assert!(!TableBuilder::new(schema).push_row(row));
    }
    let all = |count| (1..=count).map(|id| stat(id, &format!("stat_{id}")));
    for count in [0, 256] {
        let bytes = build(&tables, server::STATS, all(count));
        assert_eq!(tables.open(server::STATS, &bytes).unwrap().len(), count as usize);
    }
    let bytes = build(
        &tables,
        server::STATS,
        [stat(1, "0_base").with("bonus", 65_535u16), stat(65_535, "bonus")],
    );
    let table = tables.open(server::STATS, &bytes).unwrap();
    assert_eq!(table.get(1u32).unwrap().get("bonus"), Some(Value::UInt(65_535)));
    assert_eq!(table.get(65_535u32).unwrap().get("bonus"), Some(Value::Null));
    for (rows, error) in [
        (all(257).collect::<Vec<_>>(), "at most 256 rows"),
        (vec![stat(1, "same"), stat(2, "same")], "unique stat name"),
        (vec![stat(1, "Upper")], "[a-z0-9_]"),
        (vec![stat(1, "")], "1 to 32 bytes"),
        (
            vec![stat(1, "base").with("bonus", 2u16)],
            "bonus must name a stat row",
        ),
    ] {
        let source = MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &[], &[]))
            .with("tables/stats.cstbl", build(&tables, server::STATS, rows));
        let message = load(&source).unwrap_err().to_string();
        assert!(
            message.contains("tables/stats.cstbl") && message.contains(error),
            "{message}"
        );
    }
}

#[test]
fn t_cha_01_creation_table_budget_and_stat_limits() {
    let tables = EffectiveTables::engine_only(&engine_tables().unwrap());
    let bytes = |name, rows| build(&tables, name, rows);
    let strings =
        cs_formats::strings::parse_source("en", "test", b"'test.a' = 'A'\n 'test.b' = 'B'").unwrap();
    let source = MemorySource::new()
        .with(MANIFEST_ID, manifest("3.0", &[], &[]))
        .with(
            "strings/en/test.csstr",
            cs_formats::strings::write(&strings).unwrap(),
        )
        .with(
            "tables/creation_stats.cstbl",
            bytes(
                "creation_stats",
                vec![
                    RowInput::new(())
                        .with("id", 1u32)
                        .with("name", "test.a")
                        .with("ui_key", "a")
                        .with("order", 2u8),
                    RowInput::new(())
                        .with("id", 2u32)
                        .with("name", "test.b")
                        .with("ui_key", "b")
                        .with("order", 1u8),
                ],
            ),
        )
        .with(
            "tables/creation.cstbl",
            bytes(
                "creation",
                vec![
                    RowInput::new(())
                        .with("id", 1u32)
                        .with("race", 1u32)
                        .with("class", 1u32)
                        .with("base", vec![20i32, 10])
                        .with("points", 5u16)
                        .with("right_hand", 0u32)
                        .with("left_hand", 0u32)
                        .with("parts", Vec::<u32>::new()),
                ],
            ),
        )
        .with(
            "tables/stats.cstbl",
            bytes("stats", vec![stat(1, "a"), stat(2, "b")]),
        );
    let allocate = |profile: &Profile, spent: &[u16]| {
        profile
            .front_data()
            .creation
            .permits_creation(1, 1, 1, 0, 0, spent)
    };
    let profile = load(&source).unwrap();
    assert!(allocate(&profile, &[5, 0]));
    assert!(!allocate(&profile, &[3, 1]));
    let limit = |id, min, max| {
        RowInput::new(())
            .with("id", id)
            .with("min_points", min)
            .with("max_points", max)
    };
    let with_limit = |row| {
        source.clone().with(
            "tables/creation_stat_limits.cstbl",
            bytes(server::CREATION_STAT_LIMITS, vec![row]),
        )
    };
    let profile = load(&with_limit(limit(2u32, 1u16, 3u16))).unwrap();
    assert!(allocate(&profile, &[3, 2]));
    assert!(!allocate(&profile, &[4, 1]));
    assert!(!allocate(&profile, &[0, 5]));
    for (row, error) in [
        (limit(2u32, 4u16, 3u16), "max_points must be at least min_points"),
        (limit(3u32, 0u16, 3u16), "unknown creation stat ID"),
    ] {
        let message = load(&with_limit(row)).unwrap_err().to_string();
        assert!(message.contains(error), "{message}");
    }
}

#[test]
fn wld_120_world_keys_load_defaults_and_reject_invalid_values() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let source = MemorySource::new().with(MANIFEST_ID, manifest("3.0", &[], &[]));
    let profile = Profile::load(&source, &schema, &tables).unwrap();
    assert_eq!(profile.float(server::COMBAT_APPROACH_MARGIN), Some(0.25));
    assert_eq!(profile.int(server::COMBAT_STALL_INTERVALS), Some(2));
    assert_eq!(profile.str("wander.origin"), Some("home"));
    assert_eq!(profile.bool("npc.guard_players_first"), Some(false));
    assert_eq!(profile.bool("npc.assist_search_regions"), Some(false));
    assert_eq!(profile.bool("npc.count_npc_overkill"), Some(false));
    let world_groups = [
        "combat", "leash", "level", "npc", "regen", "respawn", "spawn", "stats", "wander",
    ];
    let mut count = 0;
    for entry in schema
        .entries()
        .filter(|entry| world_groups.contains(&entry.group()))
    {
        if entry.name == "npc.talk_action" {
            continue;
        }
        count += 1;
        let key = &entry.name;
        assert_eq!(profile.origin(key), Some(&Origin::Default), "{key}");
        assert_eq!(profile.get(key), Some(&entry.default), "{key}");
        let invalid = match &entry.ty {
            ValueType::Int { max, .. } => vec![(max + 1).to_string()],
            ValueType::Float { max, .. } => vec![format!("{:?}", max.next_up())],
            ValueType::Bool => vec!["1".into()],
            ValueType::Enum { .. } => vec!["'unknown'".into()],
            ValueType::OneOf(_) if key == "npc.activity_region" => {
                vec![
                    format!("{:?}", 8.0_f64.next_down()),
                    format!("{:?}", 1024.0_f64.next_up()),
                ]
            }
            ValueType::List { .. } if key == "wander.quadrant" => vec!["[-1]".into(), "[0, 1]".into()],
            ValueType::List { .. } if key == "respawn.protect_on" => {
                vec![
                    "['respawn', 'enter', 'zone_change', 'respawn']".into(),
                    "['logout']".into(),
                    "'enter'".into(),
                ]
            }
            ValueType::List { .. } if key == "respawn.sources" => {
                vec![
                    "[]".into(),
                    "['bind', 'start', 'table', 'saved_bind', 'invaded_home', 'start']".into(),
                    "['unknown']".into(),
                ]
            }
            ty => panic!("unexpected type {ty:?} for {key}"),
        };
        let group = entry.group();
        let (_, local) = key.split_once('.').unwrap();
        let file = cs_profile::value_file(group);
        for value in invalid {
            let source = MemorySource::new()
                .with(MANIFEST_ID, manifest("3.0", &[group], &[]))
                .with(&file, format!("{local} = {value}"));
            let error = Profile::load(&source, &schema, &tables).unwrap_err();
            let message = error.to_string();
            assert!(
                message.contains(&file) && message.contains(&format!("key `{local}`")),
                "{message}"
            );
        }
    }
    assert_eq!(count, 87); // Includes the four SKS-120 NPC settings, Q-1231's approach margin, the WLD-120 keys, Q-1609's combat.stand_on_miss,
    // Q-1753's combat.stall_intervals, Q-2008's regen.check and regen.alive_interval,
    // npc.assist_search_regions, npc.count_npc_overkill, npc.distance, npc.guard_players_first, respawn.protect_on,
    // wander.origin and wander.route.
}

#[test]
fn wld_097_q1468_protect_on_default_override_and_refusal() {
    let names = |profile: &Profile| -> Vec<String> {
        profile
            .list("respawn.protect_on")
            .unwrap()
            .iter()
            .map(|value| match value {
                ProfileValue::Str(name) => name.clone(),
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    };
    let default = load(&MemorySource::new().with(MANIFEST_ID, manifest("3.0", &[], &[]))).unwrap();
    assert_eq!(names(&default), ["respawn"]);
    let with = |value: &str| {
        MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &["respawn"], &[]))
            .with("profile/respawn.toml", format!("protect_on = {value}"))
    };
    for (value, expected) in [
        ("[]", &[][..]),
        ("['enter']", &["enter"][..]),
        (
            "['respawn', 'enter', 'zone_change']",
            &["respawn", "enter", "zone_change"][..],
        ),
    ] {
        assert_eq!(names(&load(&with(value)).unwrap()), expected);
    }
    for value in [
        "['warp']",
        "'enter'",
        "['respawn', 'enter', 'zone_change', 'enter']",
        "[1]",
    ] {
        let error = load(&with(value)).unwrap_err().to_string();
        assert!(error.contains("key `protect_on`"), "{error}");
    }
}

#[test]
fn wld_054_q1458_wander_route_default_override_and_refusal() {
    assert_eq!(
        load(&MemorySource::new().with(MANIFEST_ID, manifest("3.0", &[], &[])))
            .unwrap()
            .str("wander.route"),
        Some("always")
    );
    let with = |value: &str| {
        MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &["wander"], &[]))
            .with("profile/wander.toml", format!("route = {value}"))
    };
    for value in ["always", "outside_area"] {
        let profile = load(&with(&format!("'{value}'"))).unwrap();
        assert_eq!(profile.str("wander.route"), Some(value));
    }
    for value in ["'never'", "'outside'", "false"] {
        let error = load(&with(value)).unwrap_err().to_string();
        assert!(error.contains("key `route`"), "{error}");
    }
}

#[test]
fn wld_061_q1456_leash_from_accepts_chase_point() {
    assert_eq!(
        load(&MemorySource::new().with(MANIFEST_ID, manifest("3.0", &[], &[])))
            .unwrap()
            .str("npc.leash_from"),
        Some("home")
    );
    let with = |value: &str| {
        MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &["npc"], &[]))
            .with("profile/npc.toml", format!("leash_from = {value}"))
    };
    for value in ["home", "target", "chase_point"] {
        let profile = load(&with(&format!("'{value}'"))).unwrap();
        assert_eq!(profile.str("npc.leash_from"), Some(value));
    }
    for value in ["'chase'", "'point'", "1"] {
        let error = load(&with(value)).unwrap_err().to_string();
        assert!(error.contains("key `leash_from`"), "{error}");
    }
}

#[test]
fn wld_060_q1455_npc_distance_default_override_and_refusal() {
    assert_eq!(
        load(&MemorySource::new().with(MANIFEST_ID, manifest("3.0", &[], &[])))
            .unwrap()
            .str("npc.distance"),
        Some("3d")
    );
    let with = |value: &str| {
        MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &["npc"], &[]))
            .with("profile/npc.toml", format!("distance = {value}"))
    };
    for value in ["3d", "horizontal"] {
        let profile = load(&with(&format!("'{value}'"))).unwrap();
        assert_eq!(profile.str("npc.distance"), Some(value));
    }
    for value in ["'2d'", "'3D'", "true", "3"] {
        let error = load(&with(value)).unwrap_err().to_string();
        assert!(error.contains("key `distance`"), "{error}");
    }
}

#[test]
fn wld_120_assist_search_regions_requires_activity_regions() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let source = MemorySource::new()
        .with(MANIFEST_ID, manifest("3.0", &["npc"], &[]))
        .with("profile/npc.toml", "assist_search_regions = true");
    let error = Profile::load(&source, &schema, &tables).unwrap_err().to_string();
    assert!(
        error.contains("assist_search_regions requires a positive npc.activity_region"),
        "{error}"
    );
    let source = source.with(
        "profile/npc.toml",
        "assist_search_regions = true\nactivity_region = 8",
    );
    let profile = Profile::load(&source, &schema, &tables).unwrap();
    assert_eq!(profile.bool("npc.assist_search_regions"), Some(true));
}

#[test]
fn wld_063_region_search_requires_activity_regions() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let source = MemorySource::new()
        .with(MANIFEST_ID, manifest("3.0", &["npc"], &[]))
        .with("profile/npc.toml", "search_scope = 'region_block'");
    let error = Profile::load(&source, &schema, &tables).unwrap_err().to_string();
    assert!(
        error.contains("requires a positive npc.activity_region"),
        "{error}"
    );
    let source = source.with(
        "profile/npc.toml",
        "search_scope = 'region_block'\nactivity_region = 8",
    );
    assert!(Profile::load(&source, &schema, &tables).is_ok());
}

/// SES-011 (Q-2066): `war.start_last_winner`, the realm's last war winner before any war has finished, is a
/// nation ID or 0 (u8, default 0), set in `profile/war.toml`'s `[war]`.
#[test]
fn ses_011_q_2066_war_start_last_winner_default_value_and_bound() {
    let with = |war: &str| {
        MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &["war"], &[]))
            .with("profile/war.toml", format!("[war]\n{war}"))
    };
    let defaults = load(&MemorySource::new().with(MANIFEST_ID, manifest("3.0", &[], &[]))).unwrap();
    assert_eq!(defaults.int(server::WAR_START_LAST_WINNER), Some(0));
    assert_eq!(
        defaults.origin(server::WAR_START_LAST_WINNER),
        Some(&Origin::Default)
    );
    for value in [2, 255] {
        let profile = load(&with(&format!("start_last_winner = {value}"))).unwrap();
        assert_eq!(profile.int(server::WAR_START_LAST_WINNER), Some(value));
        assert_eq!(
            profile.origin(server::WAR_START_LAST_WINNER),
            Some(&Origin::File("profile/war.toml".into()))
        );
    }
    for invalid in ["256", "-1", "'2'"] {
        let error = load(&with(&format!("start_last_winner = {invalid}")))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("profile/war.toml") && error.contains("start_last_winner"),
            "{error}"
        );
    }
}

#[test]
fn nqs_110_time_start_defaults_bounds_and_calendar_limits() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let with = |time: &str| {
        MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &["time"], &[]))
            .with("profile/time.toml", time)
    };
    let record = |profile: &Profile| match profile.get(server::TIME_START) {
        Some(ProfileValue::Record(fields)) => ["year", "month", "day", "hour"].map(|f| match fields.get(f) {
            Some(ProfileValue::Int(v)) => *v,
            other => panic!("{f}: {other:?}"),
        }),
        other => panic!("{other:?}"),
    };
    // Default { 1, 1, 1, 0 } (NQS-110).
    let profile = Profile::load(&with("scale = 1.0"), &schema, &tables).unwrap();
    assert_eq!(record(&profile), [1, 1, 1, 0]);
    // ENV-002 lets a month and a day be 0.
    let profile = Profile::load(
        &with("start = { year = 7, month = 0, day = 0, hour = 23 }"),
        &schema,
        &tables,
    )
    .unwrap();
    assert_eq!(record(&profile), [7, 0, 0, 23]);
    // Hour 24 is out of range; a missing field is refused.
    for bad in [
        "start = { year = 1, month = 1, day = 1, hour = 24 }",
        "start = { year = 1, month = 1, day = 1 }",
    ] {
        assert!(Profile::load(&with(bad), &schema, &tables).is_err(), "{bad}");
    }
    // Month and day are bounded by time.month_max and time.day_max.
    let error = Profile::load(
        &with("month_max = 10\nstart = { year = 1, month = 11, day = 1, hour = 0 }"),
        &schema,
        &tables,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("time.start.month must be at most time.month_max"),
        "{error}"
    );
    let error = Profile::load(
        &with("day_max = 27\nstart = { year = 1, month = 1, day = 28, hour = 0 }"),
        &schema,
        &tables,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("time.start.day must be at most time.day_max"),
        "{error}"
    );
    assert!(
        Profile::load(
            &with("day_max = 27\nstart = { year = 1, month = 1, day = 27, hour = 0 }"),
            &schema,
            &tables
        )
        .is_ok()
    );
}

#[test]
fn q_374_respawn_sources_are_distinct() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let with = |respawn: &str| {
        MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &["respawn"], &[]))
            .with("profile/respawn.toml", respawn)
    };
    assert!(
        Profile::load(
            &with("sources = ['table', 'saved_bind', 'bind', 'start']"),
            &schema,
            &tables
        )
        .is_ok()
    );
    let error = Profile::load(&with("sources = ['bind', 'start', 'bind']"), &schema, &tables)
        .unwrap_err()
        .to_string();
    assert!(error.contains("respawn.sources repeats \"bind\""), "{error}");
}

/// CHA-002 (Q-1334): `characters.start_money` is a u64 from 0 to `inventory.money_max`, default 0.
#[test]
fn cha_002_q_1334_start_money_default_bounds_and_refusal() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let defaults = load(&MemorySource::new().with(MANIFEST_ID, manifest("3.0", &[], &[]))).unwrap();
    assert_eq!(defaults.int(server::START_MONEY), Some(0));
    let entry = schema.entry(server::START_MONEY).unwrap();
    assert_eq!(entry.ty, ValueType::int(0, (1 << 53) - 1));
    let with = |characters: &str, items: &str| {
        MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &["characters", "items"], &[]))
            .with("profile/characters.toml", characters)
            .with("profile/items.toml", items)
    };
    for (money, money_max) in [
        (0_i64, 1_i64),
        (12_345, 12_345),
        (1_000_000_000_000, 1_000_000_000_000),
    ] {
        let source = with(
            &format!("start_money = {money}"),
            &format!("[inventory]\nmoney_max = {money_max}"),
        );
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        assert_eq!(profile.int(server::START_MONEY), Some(money));
    }
    // The default money_max (1,000,000,000,000) bounds a profile that leaves it unset.
    let profile = Profile::load(&with("start_money = 1000000000000", ""), &schema, &tables).unwrap();
    assert_eq!(profile.int(server::START_MONEY), Some(1_000_000_000_000));
    for (characters, items, expected) in [
        (
            "start_money = 501",
            "[inventory]\nmoney_max = 500",
            "at most inventory.money_max",
        ),
        ("start_money = 1000000000001", "", "at most inventory.money_max"),
        ("start_money = -1", "", "start_money"),
        ("start_money = 9007199254740992", "", "start_money"),
        ("start_money = 1.5", "", "start_money"),
    ] {
        let error = Profile::load(&with(characters, items), &schema, &tables)
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{characters}: {error}");
    }
}

/// CHA-002 (Q-2084): `characters.start_points` is a u32, default 0.
#[test]
fn cha_002_q_2084_start_points_default_bounds_and_refusal() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let defaults = load(&MemorySource::new().with(MANIFEST_ID, manifest("3.0", &[], &[]))).unwrap();
    assert_eq!(defaults.int(server::START_POINTS), Some(0));
    let entry = schema.entry(server::START_POINTS).unwrap();
    assert_eq!(entry.ty, ValueType::int(0, i64::from(u32::MAX)));
    let with = |characters: &str| {
        MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &["characters"], &[]))
            .with("profile/characters.toml", characters)
    };
    for points in [0, 250, i64::from(u32::MAX)] {
        let profile = Profile::load(&with(&format!("start_points = {points}")), &schema, &tables).unwrap();
        assert_eq!(profile.int(server::START_POINTS), Some(points));
    }
    for characters in [
        "start_points = -1",
        "start_points = 4294967296",
        "start_points = 1.5",
    ] {
        let error = Profile::load(&with(characters), &schema, &tables)
            .unwrap_err()
            .to_string();
        assert!(error.contains("start_points"), "{characters}: {error}");
    }
}

#[test]
fn war_006_hostility_rows_accept_not_team() {
    let tables = engine_tables().unwrap();
    for (name, key) in [("hostility", "id"), ("hostility_areas", "code")] {
        let mut builder = TableBuilder::new(tables.get(name).unwrap());
        assert!(builder.push_row(RowInput::new(()).with(key, 7u32).with("players", "not_team")));
        let compiled = builder.finish(&NoResolver).unwrap();
        let table = EffectiveTables::engine_only(&tables)
            .open(name, compiled.bytes())
            .unwrap();
        assert!(matches!(
            table.get(7).unwrap().get("players"),
            Some(Value::Enum { name: "not_team", .. })
        ));
    }
}

#[test]
fn war_084_arena_hostility_is_an_optional_hostility_row_id() {
    use cs_profile::{compiled_table_id, engine::zone::HOSTILITY};

    let tables = engine_tables().unwrap();
    let mut builder = TableBuilder::new(tables.get(HOSTILITY).unwrap());
    assert!(builder.push_row(RowInput::new(()).with("id", 0u32).with("players", "not_team")));
    let compiled = builder.finish(&NoResolver).unwrap();
    let source = MemorySource::new()
        .with(MANIFEST_ID, manifest("3.0", &["war"], &[]))
        .with(compiled_table_id(HOSTILITY), compiled.bytes());
    let with_arena = |settings: &str| {
        source
            .clone()
            .with("profile/war.toml", format!("[arena]\n{settings}"))
    };

    let defaults = load(&with_arena("stadium_zones = [14]")).unwrap();
    assert_eq!(defaults.get("arena.hostility"), Some(&ProfileValue::Unset));
    assert_eq!(
        load(&with_arena("hostility = 0")).unwrap().int("arena.hostility"),
        Some(0)
    );
    let error = load(&with_arena("hostility = 1")).unwrap_err().to_string();
    assert!(
        error.contains("arena.hostility") && error.contains("missing row 1"),
        "{error}"
    );
    // Without a `hostility` table (no engine default rows) there is nothing to check the row against.
    let without_table = MemorySource::new()
        .with(MANIFEST_ID, manifest("3.0", &["war"], &[]))
        .with("profile/war.toml", "[arena]\nhostility = 1");
    assert_eq!(load(&without_table).unwrap().int("arena.hostility"), Some(1));
    for invalid in ["-1", "256", "'0'"] {
        let error = load(&with_arena(&format!("hostility = {invalid}")))
            .unwrap_err()
            .to_string();
        assert!(error.contains("arena.hostility"), "{error}");
    }
}

#[test]
fn war_entry_notice_paths_are_optional_strings() {
    let source = MemorySource::new().with(MANIFEST_ID, manifest("3.0", &[], &[]));
    let defaults = load(&source).unwrap();
    let profile = load(
        &MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &["war"], &[]))
            .with(
                "profile/war.toml",
                "[war]\nnotices_file = 'ops/notices.txt'\nstrip_file = '/ops/strip.txt'",
            ),
    )
    .unwrap();
    for (key, path) in [
        ("war.notices_file", "ops/notices.txt"),
        ("war.strip_file", "/ops/strip.txt"),
    ] {
        assert_eq!(defaults.get(key), Some(&ProfileValue::Unset));
        assert_eq!(profile.get(key), Some(&ProfileValue::from(path)));
        assert_eq!(
            profile.origin(key),
            Some(&Origin::File("profile/war.toml".into()))
        );
        let schema = profile_schema().unwrap();
        let entry = schema.entry(key).unwrap();
        assert!(entry.ty.from_toml(&toml::Value::Integer(1)).is_err());
        assert!(
            entry
                .ty
                .from_toml(&toml::Value::String("a".repeat(4097)))
                .is_err()
        );
    }
}

#[test]
fn audit_approach_profile_keys_validate_defaults_and_overrides() {
    let source = MemorySource::new()
        .with(MANIFEST_ID, manifest("3.0", &["skills"], &[]))
        .with("profile/skills.toml", "")
        .with("strings/en/skills.toml", common::SKILLS_OFFER);
    let defaults = load(&source).unwrap();
    assert_eq!(defaults.float("controls.attack_facing_dot"), Some(-1.0));
    assert_eq!(defaults.str("skills.auto_attack_on_fail"), Some("stop"));
    for value in [-1.0, 0.7, 1.0] {
        let config = source
            .clone()
            .with(
                cs_profile::engine::controls::CONTROLS_FILE,
                format!("[controls]\nattack_facing_dot = {value:.1}"),
            )
            .with("profile/skills.toml", "auto_attack_on_fail = 'continue'");
        let profile = load(&config).unwrap();
        assert_eq!(profile.float("controls.attack_facing_dot"), Some(value));
        assert_eq!(profile.str("skills.auto_attack_on_fail"), Some("continue"));
    }
    for value in ["-1.1", "1.1", "'0.7'"] {
        let config = source.clone().with(
            cs_profile::engine::controls::CONTROLS_FILE,
            format!("[controls]\nattack_facing_dot = {value}"),
        );
        assert!(
            load(&config)
                .unwrap_err()
                .to_string()
                .contains("attack_facing_dot")
        );
    }
    let invalid = source.with("profile/skills.toml", "auto_attack_on_fail = 'retry'");
    assert!(
        load(&invalid)
            .unwrap_err()
            .to_string()
            .contains("auto_attack_on_fail")
    );
}

/// NQS-070 (Q-1667, Q-1669): `entities.quest_state_bits` defaults to no rows; a row is `{ bit 16–31, quest u32,
/// status }` with `status` a quest status name as `quests.offer_requires.status` takes it, at most 16 rows, and a
/// bit used by two rows is refused. An unknown name and the old integer form are refused.
#[test]
fn nqs_070_quest_state_bits_parse_limits_and_duplicate_refusal() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let defaults = load(&MemorySource::new().with(MANIFEST_ID, manifest("3.0", &[], &[]))).unwrap();
    assert_eq!(defaults.list(server::QUEST_STATE_BITS), Some(&[][..]));
    let file = cs_profile::value_file("entities");
    let with = |rows: &str| {
        MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &["entities"], &[]))
            .with(&file, format!("quest_state_bits = {rows}"))
    };
    let profile = Profile::load(
        &with(
            "[{ bit = 16, quest = 50, status = 'active' }, { bit = 31, quest = 4294967295, status = 'available' }, \
             { bit = 17, quest = 50, status = 'ready' }, { bit = 20, quest = 51, status = 'done' }]",
        ),
        &schema,
        &tables,
    )
    .unwrap();
    let rows: Vec<_> = profile
        .list(server::QUEST_STATE_BITS)
        .unwrap()
        .iter()
        .map(|row| {
            let ProfileValue::Record(fields) = row else {
                panic!("{row:?}")
            };
            let int = |name| match fields.get(name) {
                Some(ProfileValue::Int(value)) => *value,
                other => panic!("{name}: {other:?}"),
            };
            let status = match fields.get("status") {
                Some(ProfileValue::Str(name)) => name.clone(),
                other => panic!("status: {other:?}"),
            };
            (int("bit"), int("quest"), status)
        })
        .collect();
    assert_eq!(
        rows,
        [
            (16, 50, "active".to_owned()),
            (31, 4_294_967_295, "available".to_owned()),
            (17, 50, "ready".to_owned()),
            (20, 51, "done".to_owned()),
        ]
    );

    // Sixteen rows, one per profile bit, load; a seventeenth is refused.
    let row = |bit: i64| format!("{{ bit = {bit}, quest = 1, status = 'active' }}");
    let sixteen: Vec<_> = (16..=31).map(row).collect();
    assert!(Profile::load(&with(&format!("[{}]", sixteen.join(", "))), &schema, &tables).is_ok());
    let mut seventeen = sixteen.clone();
    seventeen.push(row(16));
    for (rows, expected) in [
        (format!("[{}]", seventeen.join(", ")), "quest_state_bits"),
        (
            "[{ bit = 15, quest = 1, status = 'active' }]".to_owned(),
            "quest_state_bits",
        ),
        (
            "[{ bit = 32, quest = 1, status = 'active' }]".to_owned(),
            "quest_state_bits",
        ),
        (
            "[{ bit = 16, quest = -1, status = 'active' }]".to_owned(),
            "quest_state_bits",
        ),
        (
            "[{ bit = 16, quest = 4294967296, status = 'active' }]".to_owned(),
            "quest_state_bits",
        ),
        // An unknown status name.
        (
            "[{ bit = 16, quest = 1, status = 'finished' }]".to_owned(),
            "quest_state_bits",
        ),
        // The old integer form, under either key.
        (
            "[{ bit = 16, quest = 1, status = 1 }]".to_owned(),
            "quest_state_bits",
        ),
        (
            "[{ bit = 16, quest = 1, state = 1 }]".to_owned(),
            "quest_state_bits",
        ),
        (
            "[{ bit = 16, quest = 1, state = 'active' }]".to_owned(),
            "quest_state_bits",
        ),
        ("[{ bit = 16, quest = 1 }]".to_owned(), "quest_state_bits"),
        (
            "[{ bit = 16, quest = 1, status = 'active' }, { bit = 20, quest = 2, status = 'active' }, \
             { bit = 16, quest = 3, status = 'done' }]"
                .to_owned(),
            "entities.quest_state_bits uses bit 16 twice",
        ),
    ] {
        let error = Profile::load(&with(&rows), &schema, &tables)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&file) && error.contains(expected),
            "{rows}: {error}"
        );
    }
    // The duplicate is named at its row.
    let error = Profile::load(
        &with("[{ bit = 18, quest = 1, status = 'active' }, { bit = 18, quest = 2, status = 'ready' }]"),
        &schema,
        &tables,
    )
    .unwrap_err();
    assert!(
        error
            .problems
            .iter()
            .any(|problem| problem.key.as_deref() == Some("quest_state_bits.1.bit")),
        "{error}"
    );

    // An unknown name is refused with the same value problem as `quests.offer_requires.status` (Q-1669).
    let only_problem = |source: MemorySource| {
        let error = Profile::load(&source, &schema, &tables).unwrap_err();
        let [problem] = &error.problems[..] else {
            panic!("{error}")
        };
        (problem.key.clone(), problem.kind.to_string())
    };
    let (key, bits_problem) = only_problem(with("[{ bit = 16, quest = 1, status = 'finished' }]"));
    assert_eq!(key.as_deref(), Some("quest_state_bits"));
    let (key, offer_problem) = only_problem(
        MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &["quests_party"], &[]))
            .with(
                "profile/world/quests_party.toml",
                "[quests]\noffer_requires = { quest = 1, status = 'finished' }",
            ),
    );
    assert_eq!(key.as_deref(), Some("quests.offer_requires"));
    assert!(
        offer_problem.contains("\"available\", \"active\", \"ready\", \"done\""),
        "{offer_problem}"
    );
    assert_eq!(bits_problem, format!("item 0: {offer_problem}"));
}

/// OPS-033 (Q-1698): `social.pending_days` is written as `pending_days` under `[social]` in
/// `profile/social.toml`, and loads as that key; out of range it is refused.
#[test]
fn ops_033_social_pending_days_loads_from_the_social_file() {
    let with = |value: &str| {
        MemorySource::new()
            .with(MANIFEST_ID, manifest("3.0", &["social"], &[]))
            .with(
                "profile/social.toml",
                format!("[social]\npending_days = {value}\n"),
            )
    };
    assert_eq!(load(&with("12")).unwrap().int("social.pending_days"), Some(12));
    assert!(load(&with("65536")).is_err());
    assert_eq!(
        schema_file("social.pending_days"),
        "profile/social.toml",
        "the key's value file"
    );
}

fn schema_file(key: &str) -> String {
    profile_schema().unwrap().entry(key).unwrap().file()
}

/// WLD-098 (Q-2008): `regen.check` is `timer` (default) or `client`; `regen.alive_interval` is
/// 1 – 60 s, default 10.
#[test]
fn wld_098_q_2008_regen_check_and_alive_interval_load_defaults_and_reject_invalid_values() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let base = MemorySource::new().with(MANIFEST_ID, manifest("3.0", &["regen"], &[]));
    let profile = Profile::load(&base.clone().with("profile/regen.toml", ""), &schema, &tables).unwrap();
    assert_eq!(profile.str("regen.check"), Some("timer"));
    assert_eq!(profile.float("regen.alive_interval"), Some(10.0));
    let source = base
        .clone()
        .with("profile/regen.toml", "check = 'client'\nalive_interval = 60.0");
    let profile = Profile::load(&source, &schema, &tables).unwrap();
    assert_eq!(profile.str("regen.check"), Some("client"));
    assert_eq!(profile.float("regen.alive_interval"), Some(60.0));
    for bad in [
        "check = 'packet'",
        "alive_interval = 0.5",
        "alive_interval = 61.0",
    ] {
        let source = base.clone().with("profile/regen.toml", bad);
        assert!(Profile::load(&source, &schema, &tables).is_err(), "{bad}");
    }
}
