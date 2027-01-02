//! Data acceptance for SKS-001–010, SKS-110 and SKS-120.

#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

mod common;

use cs_formats::table::{KeyRef, Lookup, NoResolver, Value, source::compile_with_schema};
use cs_pack_core::Role;
use cs_profile::{
    EffectiveTables, FolderSource, MANIFEST_ID, MemorySource, Origin, Profile, ProfileValue,
    engine::{engine_tables, npcs, profile_schema, skill_server::*},
    rules::{RuleDefault, RuleSignature, RuleType, engine_rule},
};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/complete-profile");

const TABLES: [(&str, &str); 6] = [
    (
        SKILLS,
        "id,name,classes,tree,page,flags,projectile_aim\n2,skill.ember,1,3,1,melee_strike,middle\n",
    ),
    (SKILL_EFFECTS, ""),
    (STATUSES, "id,key,states\n4,staggered,stunned\n"),
    (SKILL_TREES, "id,label,page\n3,skill.ember_tree,1\n"),
    (SKILL_PAGES, "id,key,classes\n1,ember,1\n"),
    (CLASS_CHANGES, "from,to\n1,1\n"),
];

fn compiled(
    tables: &EffectiveTables,
    name: &str,
    file: &str,
    text: &str,
    resolver: &impl cs_formats::table::RefResolver,
) -> Result<Vec<u8>, String> {
    compile_with_schema(
        tables.schema(name).unwrap(),
        file,
        text.as_bytes(),
        resolver,
        &Default::default(),
    )
    .map(|table| table.bytes)
    .map_err(|errors| {
        errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    })
}

#[test]
fn fixture_tables_and_csv_agree() {
    let profile = Profile::load(
        &FolderSource::new(FIXTURE),
        &profile_schema().unwrap(),
        &engine_tables().unwrap(),
    )
    .unwrap();
    let tables = profile.tables();
    for (name, csv) in TABLES {
        assert_eq!(npcs::table_role(name), Some(Role::Both));
        let file = format!("tables/{name}.toml");
        let text = std::fs::read_to_string(format!("{FIXTURE}/{file}")).unwrap();
        let bytes = compiled(tables, name, &file, &text, &NoResolver).unwrap();
        let table = tables.open(name, &bytes).unwrap();
        assert_eq!(table.len(), 1);
        if name == STATUSES {
            assert_eq!(status_slot(&table.row(0).unwrap()), Some(4));
        }
        let csv_file = format!("tables/{name}.csv");
        if name == SKILL_EFFECTS {
            let error = compiled(
                tables,
                name,
                &csv_file,
                "skill,order,kind\n2,0,spell\n",
                &NoResolver,
            )
            .unwrap_err();
            assert!(error.contains("mods"), "{error}");
        } else {
            assert_eq!(
                compiled(tables, name, &csv_file, csv, &NoResolver).unwrap(),
                bytes
            );
        }
    }
}

#[test]
fn diagnostics_identify_row_and_column() {
    let tables = EffectiveTables::engine_only(&engine_tables().unwrap());
    for (name, input, column) in [
        (SKILL_EFFECTS, "skill = 2\norder = 0\nkind = 'status'", "status"),
        (SKILL_EFFECTS, "skill = 2\norder = 0\nkind = 'script'", "rule"),
        (SKILL_EFFECTS, "skill = 2\norder = 0\nkind = 'transform'", "form"),
        (
            SKILL_EFFECTS,
            "skill = 2\norder = 0\nkind = 'spell'\nduration = -0.5",
            "duration",
        ),
        (STATUSES, "id = 2\nkey = 'Bad key'", "key"),
        (
            SKILLS,
            "id = 2\nname = 'skill.ember'\ncast_action = 'Bad action'",
            "cast_action",
        ),
        (
            SKILL_EFFECTS,
            "skill = 2\norder = 0\nkind = 'over_time'\ntotal = 5",
            "status",
        ),
        (
            SKILL_EFFECTS,
            "skill = 2\norder = 0\nkind = 'over_time'\ntotal = 5\nstatus = 4\nduration = -1",
            "duration",
        ),
        (
            npcs::NPC_COMBAT,
            "id = 2\nspecial_chance = 10001",
            "special_chance",
        ),
    ] {
        let bytes = compiled(
            &tables,
            name,
            &format!("tables/{name}.toml"),
            &format!("[[row]]\n{input}\n"),
            &NoResolver,
        )
        .unwrap();
        let error = tables.open(name, &bytes).unwrap_err().to_string();
        for part in [cs_profile::compiled_table_id(name).as_str(), "2", column] {
            assert!(error.contains(part), "missing {part} in {error}");
        }
    }
    let bytes = compiled(
        &tables,
        SKILL_TREES,
        "trees.csv",
        &format!(
            "id,label\n{}",
            (0..257)
                .map(|id| format!("{id},skill.tree\n"))
                .collect::<String>()
        ),
        &NoResolver,
    )
    .unwrap();
    let error = tables.open(SKILL_TREES, &bytes).unwrap_err().to_string();
    assert!(error.contains("256.id"), "{error}");
    let classes = format!(
        "from,to\n{}",
        (0..1_025).map(|id| format!("0,{id}\n")).collect::<String>()
    );
    let bytes = compiled(&tables, CLASS_CHANGES, "classes.csv", &classes, &NoResolver).unwrap();
    let error = tables.open(CLASS_CHANGES, &bytes).unwrap_err().to_string();
    assert!(error.contains("1024") && error.contains("from"), "{error}");
}

#[test]
fn references_unique_keys_and_scalar_ranges_are_checked() {
    let tables = EffectiveTables::engine_only(&engine_tables().unwrap());
    let resolver = |_: &str, _: KeyRef<'_>| Lookup::Missing;
    for (name, input, column) in [
        (
            SKILLS,
            "id = 2\nname = 'skill.ember'\ncast_effect = 1",
            "cast_effect",
        ),
        (STATUSES, "id = 2\nkey = 'dazed'\neffect = 1", "effect"),
        (SKILL_EFFECTS, "skill = 2\norder = 0\nkind = 'spell'", "skill"),
        (
            SKILL_EFFECTS,
            "skill = 2\norder = 0\nkind = 'status'\nstatus = 5",
            "status",
        ),
        (SKILL_EFFECTS, "skill = 2\norder = 4\nkind = 'strike'", "order"),
    ] {
        let file = format!("tables/{name}.toml");
        let error = compiled(&tables, name, &file, &format!("[[row]]\n{input}\n"), &resolver).unwrap_err();
        assert!(error.contains(&file) && error.contains(column), "{error}");
    }
    let error = compiled(
        &tables,
        STATUSES,
        "tables/statuses.csv",
        "id,key\n2,dazed\n3,dazed\n",
        &NoResolver,
    )
    .unwrap_err();
    assert!(
        error.contains("tables/statuses.csv") && error.contains("key"),
        "{error}"
    );
    for (name, column, text) in [
        (npcs::NPC_COMBAT, "cast_skill", "id,cast_skill\n2,3\n"),
        (npcs::NPC_COMBAT, "special_skill", "id,special_skill\n2,3\n"),
        (npcs::NPC_COMBAT, "heal_skill", "id,heal_skill\n2,3\n"),
        (CLASS_CHANGES, "to", "from,to\n1,3\n"),
        (SKILLS, "classes", "id,name,classes\n2,skill.ember,3\n"),
        (SKILLS, "forms", "id,name,forms\n2,skill.ember,3\n"),
        (SKILL_TREES, "classes", "id,label,classes\n2,skill.tree,3\n"),
        (SKILL_PAGES, "classes", "id,key,classes\n2,ember,3\n"),
        (
            SKILL_EFFECTS,
            "form",
            "[[row]]\nskill = 2\norder = 0\nkind = 'transform'\nform = 3\nstatus = 4\n",
        ),
        (
            SKILL_EFFECTS,
            "cure_statuses",
            "[[row]]\nskill = 2\norder = 0\nkind = 'cure'\ncure_statuses = [3]\n",
        ),
    ] {
        let suffix = if name == SKILL_EFFECTS { "toml" } else { "csv" };
        let file = format!("tables/{name}.{suffix}");
        let bytes = compiled(&tables, name, &file, text, &NoResolver).unwrap();
        let table = tables.open(name, &bytes).unwrap();
        let error =
            npcs::validate_table(&file, name, &table, |_, key| Some(key != KeyRef::U32(3))).unwrap_err();
        assert!(
            error.contains(&file) && error.contains("row key") && error.contains(column),
            "{error}"
        );
    }
}

#[test]
fn effective_skill_table_accepts_profile_columns() {
    let engine = engine_tables().unwrap();
    let schema = include_str!("../src/engine/skill_server/skills.toml");
    let extension = schema.trim_end().strip_suffix(']').unwrap().to_owned()
        + "{ name = \"custom\", type = \"bool\", default = false }]";
    let source = MemorySource::new()
        .with(MANIFEST_ID, common::manifest("3.0", &[], &[SKILLS]))
        .with("profile/tables/skills.schema.toml", extension);
    let profile = Profile::load(&source, &profile_schema().unwrap(), &engine).unwrap();
    let tables = profile.tables();
    let bytes = compiled(
        tables,
        SKILLS,
        "skill.csv",
        "id,name,custom\n1,skill.ember,true\n",
        &NoResolver,
    )
    .unwrap();
    assert_eq!(
        tables
            .open(SKILLS, &bytes)
            .unwrap()
            .get(1u32)
            .unwrap()
            .get("custom"),
        Some(Value::Bool(true))
    );
}

/// FXR-105: the skills table's engine columns for skill effects default to no effect, joint -1,
/// `point` motion, `default` aim, speed 0 and no ground target or shake; `projectile_motion` and
/// `projectile_aim` (Q-2698) take their three names, `projectile_speed` 0 to 1,000 and `cast_joints`
/// at most two joints.
#[test]
fn fxr_105_skill_effect_columns_default_and_bound() {
    let tables = EffectiveTables::engine_only(&engine_tables().unwrap());
    let bytes = compiled(
        &tables,
        SKILLS,
        "tables/skills.csv",
        "id,name\n2,skill.ember\n",
        &NoResolver,
    )
    .unwrap();
    let table = tables.open(SKILLS, &bytes).unwrap();
    let row = table.get(2u32).unwrap();
    for column in [
        "cast_effect",
        "release_effect",
        "projectile_effect",
        "target_effect",
    ] {
        assert_eq!(row.get(column), Some(Value::Null), "{column}");
    }
    assert_eq!(row.get("cast_joints"), Some(Value::List(Vec::new())));
    for column in ["release_joint", "projectile_joint", "target_joint"] {
        assert_eq!(row.get(column), Some(Value::Int(-1)), "{column}");
    }
    assert_eq!(
        row.get("projectile_motion"),
        Some(Value::Enum {
            index: 0,
            name: "point"
        })
    );
    assert_eq!(
        row.get("projectile_aim"),
        Some(Value::Enum {
            index: 0,
            name: "default"
        })
    );
    assert_eq!(row.get("projectile_speed"), Some(Value::F32(0.0)));
    for column in ["target_ground", "shakes"] {
        assert_eq!(row.get(column), Some(Value::Bool(false)), "{column}");
    }

    let row = |extra: &str| format!("[[row]]\nid = 2\nname = 'skill.ember'\n{extra}\n");
    let bytes = compiled(
        &tables,
        SKILLS,
        "tables/skills.toml",
        &row(
            "cast_joints = [-1, 4]\nprojectile_motion = 'arc'\nprojectile_aim = 'joint'\n\
              projectile_speed = 1000\ntarget_ground = true\nshakes = true",
        ),
        &NoResolver,
    )
    .unwrap();
    let table = tables.open(SKILLS, &bytes).unwrap();
    let set = table.get(2u32).unwrap();
    assert_eq!(
        set.get("cast_joints"),
        Some(Value::List(vec![Value::Int(-1), Value::Int(4)]))
    );
    assert_eq!(
        set.get("projectile_motion"),
        Some(Value::Enum {
            index: 2,
            name: "arc"
        })
    );
    assert_eq!(
        set.get("projectile_aim"),
        Some(Value::Enum {
            index: 2,
            name: "joint"
        })
    );
    assert_eq!(set.get("projectile_speed"), Some(Value::F32(1000.0)));
    assert_eq!(set.get("target_ground"), Some(Value::Bool(true)));
    assert_eq!(set.get("shakes"), Some(Value::Bool(true)));

    for (extra, column) in [
        ("cast_joints = [-1, 4, 5]", "cast_joints"),
        ("projectile_motion = 'spiral'", "projectile_motion"),
        ("projectile_aim = 'centre'", "projectile_aim"),
        ("projectile_aim = 1", "projectile_aim"),
        ("projectile_speed = 1000.5", "projectile_speed"),
        ("projectile_speed = -1", "projectile_speed"),
    ] {
        let error = compiled(&tables, SKILLS, "tables/skills.toml", &row(extra), &NoResolver).unwrap_err();
        assert!(error.contains(column), "{extra}: {error}");
    }
}

#[test]
fn settings_default_and_reject_invalid_values() {
    let schema = profile_schema().unwrap();
    let engine = engine_tables().unwrap();
    let empty = Profile::load(&common::profile_with(&[]), &schema, &engine).unwrap();
    let fixture = Profile::load(&FolderSource::new(FIXTURE), &schema, &engine).unwrap();
    for (group, key, default, invalid) in [
        ("skills", "range_margin", "0.0", "11"),
        ("skills", "range_target_radius", "true", "1"),
        ("skills", "range_caster_radius", "false", "1"),
        ("skills", "range_margin_ground", "''", "-1"),
        ("skills", "range_tolerance", "1.0", "21"),
        ("skills", "area_target_radius", "false", "1"),
        ("skills", "area_skip_protected", "false", "1"),
        ("skills", "whole_point", "false", "1"),
        ("skills", "move_tolerance", "0.1", "3"),
        ("skills", "cooldown_tolerance", "0.0", "2"),
        ("skills", "global_cooldown", "0.0", "11"),
        ("skills", "miss_resets_cooldown", "false", "1"),
        ("skills", "cast_while_protected", "false", "1"),
        ("skills", "background_max", "4", "9"),
        ("skills", "hit_report_early", "0.3", "3"),
        ("skills", "ground_hit_radius", "2.0", "21"),
        ("skills", "over_time_max", "20", "65"),
        ("skills", "statuses_max", "64", "0"),
        ("skills", "stun_status", "''", "'broken symbol'"),
        ("skills", "cooldowns_persist", "true", "1"),
        (
            "skills",
            "auto_attack",
            "[]",
            "[{ weapon_kinds = [65536], classes = [], skill = 2 }]",
        ),
        ("skills", "auto_attack_gap", "0.0", "6"),
        ("skills", "stealth_despawn_delay", "0.3", "11"),
        ("npc", "skill_mp", "false", "1"),
        ("npc", "cast_min", "0.0", "11"),
        ("npc", "cast_interruptible", "false", "1"),
        ("npc", "heal_notice_range", "0.0", "101"),
    ] {
        let name = format!("{group}.{key}");
        assert_eq!(empty.origin(&name), Some(&Origin::Default));
        assert_ne!(fixture.origin(&name), Some(&Origin::Default));
        let explicit = common::profile_with(&[(group, &format!("{key} = {default}"))]);
        assert_eq!(
            empty.get(&name),
            Profile::load(&explicit, &schema, &engine).unwrap().get(&name)
        );
        let bad = common::profile_with(&[(group, &format!("{key} = {invalid}"))]);
        let error = Profile::load(&bad, &schema, &engine).unwrap_err().to_string();
        assert!(
            error.contains(&format!("profile/{group}.toml")) && error.contains(key),
            "{error}"
        );
    }
    let sks_layout = common::profile_with(&[("skills", "[npc]\ncast_min = 1.5")]);
    let profile = Profile::load(&sks_layout, &schema, &engine).unwrap();
    assert_eq!(profile.get("npc.cast_min"), Some(&ProfileValue::Float(1.5)));
    assert_eq!(
        profile.origin("npc.cast_min"),
        Some(&Origin::File("profile/skills.toml".into()))
    );
    let duplicate = common::profile_with(&[("npc", "cast_min = 0.5"), ("skills", "[npc]\ncast_min = 1.5")]);
    let error = Profile::load(&duplicate, &schema, &engine)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("profile/skills.toml") && error.contains("npc.cast_min"),
        "{error}"
    );
    assert_eq!(empty.get("skills.stun_status"), Some(&ProfileValue::Unset));
}

#[test]
fn q_1106_skill_timing_fire_at_is_a_bounded_fraction_defaulting_to_one() {
    let timing = engine_rule("skill_timing").unwrap();
    let field = timing
        .outputs
        .iter()
        .find(|field| field.name == "fire_at")
        .unwrap();
    assert_eq!(
        field.ty,
        RuleType::Optional {
            value: Box::new(RuleType::Number { min: 0.0, max: 1.0 })
        }
    );
    assert_eq!(
        timing.default.get("fire_at"),
        Some(&RuleDefault::Number { value: 1.0 })
    );
}

/// Q-1261 (SKS-034, SKS-120): `skill_timing` returns `action_time`, 0 – 60 s, default 0; with
/// `skills.busy_through_action` (default false) basic strikes and movement wait that long after fire.
/// Q-1293 (SKS-039): `skills.auto_attack_on_fail` is `stop` (default) or `continue`.
#[test]
fn q_1261_q_1293_action_time_busy_through_action_and_auto_attack_on_fail() {
    let timing = engine_rule("skill_timing").unwrap();
    let field = timing
        .outputs
        .iter()
        .find(|field| field.name == "action_time")
        .unwrap();
    assert_eq!(
        field.ty,
        RuleType::Optional {
            value: Box::new(RuleType::Number { min: 0.0, max: 60.0 })
        }
    );
    assert_eq!(
        timing.default.get("action_time"),
        Some(&RuleDefault::Number { value: 0.0 })
    );

    let schema = profile_schema().unwrap();
    let engine = engine_tables().unwrap();
    let empty = Profile::load(&common::profile_with(&[]), &schema, &engine).unwrap();
    assert_eq!(
        empty.get("skills.busy_through_action"),
        Some(&ProfileValue::Bool(false))
    );
    assert_eq!(
        empty.get("skills.auto_attack_on_fail"),
        Some(&ProfileValue::Str("stop".into()))
    );
    let set = common::profile_with(&[(
        "skills",
        "busy_through_action = true\nauto_attack_on_fail = 'continue'",
    )]);
    let profile = Profile::load(&set, &schema, &engine).unwrap();
    assert_eq!(
        profile.get("skills.busy_through_action"),
        Some(&ProfileValue::Bool(true))
    );
    assert_eq!(
        profile.get("skills.auto_attack_on_fail"),
        Some(&ProfileValue::Str("continue".into()))
    );
    for bad in ["busy_through_action = 1", "auto_attack_on_fail = 'retry'"] {
        let error = Profile::load(&common::profile_with(&[("skills", bad)]), &schema, &engine)
            .unwrap_err()
            .to_string();
        assert!(error.contains("profile/skills.toml"), "{error}");
    }
}

/// Q-2436 (SKS-036, SKS-039): `skills.weapon_at_fire` is a bool (default true) and
/// `skills.auto_attack_target_lost` is `interrupt` (default) or `fires`.
#[test]
fn q_2436_weapon_at_fire_and_auto_attack_target_lost() {
    let schema = profile_schema().unwrap();
    let engine = engine_tables().unwrap();
    let empty = Profile::load(&common::profile_with(&[]), &schema, &engine).unwrap();
    assert_eq!(
        empty.get("skills.weapon_at_fire"),
        Some(&ProfileValue::Bool(true))
    );
    assert_eq!(
        empty.get("skills.auto_attack_target_lost"),
        Some(&ProfileValue::Str("interrupt".into()))
    );
    let set = common::profile_with(&[(
        "skills",
        "weapon_at_fire = false\nauto_attack_target_lost = 'fires'",
    )]);
    let profile = Profile::load(&set, &schema, &engine).unwrap();
    assert_eq!(
        profile.get("skills.weapon_at_fire"),
        Some(&ProfileValue::Bool(false))
    );
    assert_eq!(
        profile.get("skills.auto_attack_target_lost"),
        Some(&ProfileValue::Str("fires".into()))
    );
    for bad in ["weapon_at_fire = 'no'", "auto_attack_target_lost = 'keep'"] {
        let error = Profile::load(&common::profile_with(&[("skills", bad)]), &schema, &engine)
            .unwrap_err()
            .to_string();
        assert!(error.contains("profile/skills.toml"), "{error}");
    }
}

/// Q-2464 (SKS-038, SKS-120): `skills.ground_flight_hits` is `aim` (default) or `first`.
#[test]
fn q_2464_ground_flight_hits_is_aim_or_first() {
    let schema = profile_schema().unwrap();
    let engine = engine_tables().unwrap();
    let empty = Profile::load(&common::profile_with(&[]), &schema, &engine).unwrap();
    assert_eq!(
        empty.get("skills.ground_flight_hits"),
        Some(&ProfileValue::Str("aim".into()))
    );
    let set = common::profile_with(&[("skills", "ground_flight_hits = 'first'")]);
    let profile = Profile::load(&set, &schema, &engine).unwrap();
    assert_eq!(
        profile.get("skills.ground_flight_hits"),
        Some(&ProfileValue::Str("first".into()))
    );
    for bad in ["ground_flight_hits = 'nearest'", "ground_flight_hits = true"] {
        let error = Profile::load(&common::profile_with(&[("skills", bad)]), &schema, &engine)
            .unwrap_err()
            .to_string();
        assert!(error.contains("profile/skills.toml"), "{error}");
    }
}

/// Q-2650 (SKS-038): `skills.straight_shots` is a bool defaulting to false and `skills.straight_wait` seconds from 0
/// to 5 defaulting to 1; the complete fixture sets both, and a value of the wrong kind or out of range names the file.
#[test]
fn q_2650_straight_shots_and_straight_wait() {
    let schema = profile_schema().unwrap();
    let engine = engine_tables().unwrap();
    let empty = Profile::load(&common::profile_with(&[]), &schema, &engine).unwrap();
    assert_eq!(
        empty.get("skills.straight_shots"),
        Some(&ProfileValue::Bool(false))
    );
    assert_eq!(empty.get("skills.straight_wait"), Some(&ProfileValue::Float(1.0)));
    let fixture = Profile::load(&FolderSource::new(FIXTURE), &schema, &engine).unwrap();
    assert_eq!(
        fixture.get("skills.straight_shots"),
        Some(&ProfileValue::Bool(true))
    );
    assert_eq!(
        fixture.get("skills.straight_wait"),
        Some(&ProfileValue::Float(0.5))
    );
    let set = common::profile_with(&[("skills", "straight_shots = true\nstraight_wait = 5.0")]);
    let profile = Profile::load(&set, &schema, &engine).unwrap();
    assert_eq!(
        profile.get("skills.straight_shots"),
        Some(&ProfileValue::Bool(true))
    );
    assert_eq!(
        profile.get("skills.straight_wait"),
        Some(&ProfileValue::Float(5.0))
    );
    for bad in [
        "straight_shots = 1",
        "straight_shots = 'yes'",
        "straight_wait = 5.5",
        "straight_wait = -0.5",
    ] {
        let error = Profile::load(&common::profile_with(&[("skills", bad)]), &schema, &engine)
            .unwrap_err()
            .to_string();
        assert!(error.contains("profile/skills.toml"), "{bad}: {error}");
    }
}

/// Q-2465 (SKS-036, SKS-110): `skill_cost` may return `at_landing`, an optional bool defaulting to
/// false, after `on_effect`.
#[test]
fn q_2465_skill_cost_at_landing_is_an_optional_bool_defaulting_to_false() {
    let cost = engine_rule("skill_cost").unwrap();
    let names: Vec<_> = cost.outputs.iter().map(|field| field.name.as_str()).collect();
    assert_eq!(
        names,
        ["mp", "hp", "item", "item_count", "on_effect", "at_landing"]
    );
    let field = cost
        .outputs
        .iter()
        .find(|field| field.name == "at_landing")
        .unwrap();
    assert_eq!(
        field.ty,
        RuleType::Optional {
            value: Box::new(RuleType::Bool)
        }
    );
    assert_eq!(
        cost.default.get("at_landing"),
        Some(&RuleDefault::Bool { value: false })
    );
}

/// Q-1262 (SKS-001 `flags`, SKS-031 step 5): `locks_background` is a `skills.flags` value, last in
/// schema order (it changes the table's schema hash, TBL-012).
#[test]
fn q_1262_skills_flags_include_locks_background() {
    let tables = EffectiveTables::engine_only(&engine_tables().unwrap());
    let toml = "[[row]]\nid = 2\nname = 'skill.ember'\nclasses = [1]\ntree = 3\npage = 1\n\
                flags = ['melee_strike', 'locks_background']";
    let bytes = compiled(&tables, SKILLS, "tables/skills.toml", toml, &NoResolver).unwrap();
    let table = tables.open(SKILLS, &bytes).unwrap();
    let row = table.row(0).unwrap();
    assert!(
        matches!(row.get("flags"), Some(Value::Flags(ref flags))
            if flags.contains("locks_background") && flags.contains("melee_strike")),
        "{:?}",
        row.get("flags")
    );
    let error = compiled(
        &tables,
        SKILLS,
        "tables/skills.toml",
        "[[row]]\nid = 2\nname = 'skill.ember'\nflags = ['locks_everything']",
        &NoResolver,
    )
    .unwrap_err();
    assert!(error.contains("flags"), "{error}");
}

#[test]
fn skill_rule_exports_and_signatures_round_trip() {
    let rules = [
        "skill_known",
        "quest_done",
        "relation",
        "skill_check",
        "skill_client_check",
        "skill_tooltip",
        "skill_timing",
        "skill_cost",
        "skill_hit",
        "skill_damage",
        "skill_flight_speed",
        "skill_heal",
        "skill_over_time",
        "status_values",
        "status_repeat",
        "resurrect_vitals",
        "resurrect_experience",
        "warp_home",
        "skill_point_spend",
        "skill_reset_price",
        "skill_reset_allowed",
        "skill_points_total",
        "class_change_offer",
        "class_change_allowed",
        "npc_action",
    ];
    let mut src = MemorySource::new().with(MANIFEST_ID, common::manifest("3.0", &[], &[]));
    for name in rules {
        let signature = engine_rule(name).unwrap();
        assert_eq!(
            *signature,
            toml::from_str::<RuleSignature>(&toml::to_string(signature).unwrap()).unwrap()
        );
        src.insert(
            format!("profile/rules/{name}.luau"),
            format!("return {{ {name} = function() end }}"),
        );
    }
    let profile = Profile::load_with_rule_exports(
        &src,
        &profile_schema().unwrap(),
        &engine_tables().unwrap(),
        |_, file, _| {
            Ok(vec![
                file.trim_start_matches("profile/rules/")
                    .trim_end_matches(".luau")
                    .to_owned(),
            ])
        },
    )
    .unwrap();
    assert_eq!(profile.rule_bindings().len(), rules.len());
    for name in rules {
        assert_eq!(
            profile.rule_bindings()[name],
            format!("profile/rules/{name}.luau")
        );
    }
}

#[test]
fn all_effect_kinds_use_the_compound_key() {
    let tables = EffectiveTables::engine_only(&engine_tables().unwrap());
    let mut input = String::new();
    for (index, (kind, extra)) in [
        ("strike", ""),
        ("spell", ""),
        ("over_time", ""),
        ("status", "status = 4"),
        ("cure", ""),
        ("resurrect", ""),
        ("warp", ""),
        ("transform", "form = 2\nstatus = 1"),
        ("taunt", ""),
        ("wear", ""),
        ("script", "rule = 'custom_effect'"),
        ("extend", ""),
        ("familiar", "familiar_action = 'summon'"),
        ("summon", "companion = 3"),
        ("choice", "choice_list = 2"),
    ]
    .into_iter()
    .enumerate()
    {
        use std::fmt::Write as _;
        writeln!(
            input,
            "[[row]]\nskill = {}\norder = {}\nkind = '{kind}'\n{extra}",
            index / 4 + 1,
            index % 4
        )
        .unwrap();
    }
    let bytes = compiled(
        &tables,
        SKILL_EFFECTS,
        "tables/skill_effects.toml",
        &input,
        &NoResolver,
    )
    .unwrap();
    let table = tables.open(SKILL_EFFECTS, &bytes).unwrap();
    assert_eq!(table.len(), 15);
    assert!(tables.open(SKILL_EFFECTS, &bytes[..bytes.len() - 1]).is_err());
    let schema = tables.schema(SKILL_EFFECTS).unwrap();
    let options = cs_formats::table::source::SourceOptions {
        max_bytes: input.len() - 1,
        ..Default::default()
    };
    assert!(
        compile_with_schema(
            schema,
            "tables/skill_effects.toml",
            input.as_bytes(),
            &NoResolver,
            &options
        )
        .is_err()
    );
}

#[test]
fn rule_shape_checks_cover_conditional_fields_and_ranges() {
    use cs_profile::rules::{
        check_class_change_offer_shape, check_skill_check_shape, check_status_values_duration,
    };
    assert!(check_class_change_offer_shape("offer", Some(&[1, 2])));
    assert!(!check_class_change_offer_shape("offer", None));
    assert!(!check_class_change_offer_shape("offer", Some(&[1; 9])));
    assert!(check_class_change_offer_shape("none", Some(&[])));
    assert!(!check_class_change_offer_shape("none", Some(&[1])));
    assert!(check_skill_check_shape("state", Some("skill.disabled")));
    assert!(!check_skill_check_shape("state", Some("Invalid text")));
    assert!(check_status_values_duration(-1.0));
    assert!(check_status_values_duration(604_800.0));
    assert!(!check_status_values_duration(-0.5));
    assert!(!check_status_values_duration(f64::NAN));
}
