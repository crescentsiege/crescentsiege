//! M9 skill tables and settings (SKS-001–010, SKS-120).

use cs_formats::table::{Schema, Table, Value, ids};
use cs_pack_core::Role;

use crate::{
    DeclareError, EngineTables, Entry, ProfileSchema, ProfileValue, RecordField, RegisterError, ValueType,
};

use super::front::{Check, Checked};

pub const SKILLS: &str = "skills";
pub const SKILL_EFFECTS: &str = "skill_effects";
pub const STATUSES: &str = "statuses";
pub const SKILL_TREES: &str = "skill_trees";
pub const SKILL_PAGES: &str = "skill_pages";
pub const CLASS_CHANGES: &str = "class_changes";

const SCHEMAS: &[(&str, &str)] = &[
    (SKILLS, include_str!("skill_server/skills.toml")),
    (SKILL_EFFECTS, include_str!("skill_server/skill_effects.toml")),
    (STATUSES, include_str!("skill_server/statuses.toml")),
    (SKILL_TREES, include_str!("skill_server/skill_trees.toml")),
    (SKILL_PAGES, include_str!("skill_server/skill_pages.toml")),
    (CLASS_CHANGES, include_str!("skill_server/class_changes.toml")),
];

pub fn table_role(name: &str) -> Option<Role> {
    SCHEMAS
        .iter()
        .any(|(table, _)| *table == name)
        .then_some(Role::Both)
}

pub(super) fn register_tables(tables: &mut EngineTables) -> Result<(), DeclareError> {
    for &(name, source) in SCHEMAS {
        let schema = Schema::from_toml(source).map_err(|error| DeclareError::Schema {
            table: name.into(),
            error,
        })?;
        tables.declare(name, schema)?;
    }
    Ok(())
}

/// SKS-004's default slot is the row's own ID.
pub fn status_slot(row: &cs_formats::table::RowRef<'_>) -> Option<u16> {
    let value = match row.get("slot") {
        Some(Value::UInt(slot)) => slot,
        Some(Value::Null) => match row.get("id")? {
            Value::UInt(id) => id,
            _ => return None,
        },
        _ => return None,
    };
    u16::try_from(value).ok()
}

pub(crate) fn validate_table(name: &str, table: &Table) -> Checked {
    let limit = match name {
        SKILLS => Some((65_536, "id")),
        SKILL_EFFECTS => Some((262_144, "skill")),
        SKILL_TREES => Some((256, "id")),
        CLASS_CHANGES => Some((1_024, "from")),
        STATUSES | super::npcs::NPC_COMBAT => None,
        _ => return Ok(()),
    };
    let file = crate::compiled_table_id(name);
    let check = Check::root(&file);
    if let Some((max, column)) = limit
        && let Some(row) = table.row(max)
    {
        return Err(check
            .at(row.key())
            .at(column)
            .error(format!("at most {max} rows")));
    }
    let mut status_keys = std::collections::BTreeSet::new();
    for row in table.rows() {
        let at = check.at(row.key());
        match name {
            SKILLS => {
                for column in ["cast_action", "release_action"] {
                    if let Some(Value::Str(action)) = row.get(column) {
                        at.at(column).require(
                            ids::is_valid_symbol(action),
                            "expected an action name using [a-z0-9_]",
                        )?;
                    }
                }
            }
            STATUSES => {
                let key = row.get("key");
                at.at("key").require(
                    matches!(key, Some(Value::Str(key)) if ids::is_valid_symbol(key) && status_keys.insert(key)),
                    "expected a unique status key of 1 to 32 bytes using [a-z0-9_]",
                )?;
            }
            SKILL_EFFECTS => {
                if let Some(Value::F32(duration)) = row.get("duration") {
                    at.at("duration").require(
                        valid_duration(f64::from(duration)),
                        "expected -1 or 0 to 604800 seconds",
                    )?;
                }
                if let Some(Value::Str(rule)) = row.get("rule") {
                    at.at("rule")
                        .require(crate::manifest::is_valid_rule_name(rule), "expected a rule name")?;
                }
                let periodic = matches!(
                    row.get("kind"),
                    Some(Value::Enum {
                        name: "over_time",
                        ..
                    })
                ) && matches!(row.get("total"), Some(Value::Int(total)) if total != 0);
                if periodic {
                    at.at("duration").require(
                        matches!(row.get("duration"), Some(Value::F32(duration)) if duration >= 0.0),
                        "a nonzero periodic total requires a nonnegative duration",
                    )?;
                }
                // SKS-010 (Q-980): `transform` needs both `status` and `form`.
                let required: &[&str] = match row.get("kind") {
                    _ if periodic => &["status"],
                    Some(Value::Enum { name: "status", .. }) => &["status"],
                    Some(Value::Enum {
                        name: "transform", ..
                    }) => &["form", "status"],
                    Some(Value::Enum { name: "script", .. }) => &["rule"],
                    _ => &[],
                };
                for &column in required {
                    at.at(column).require(
                        !matches!(row.get(column), None | Some(Value::Null)),
                        "column is required for this effect kind",
                    )?;
                }
            }
            super::npcs::NPC_COMBAT => {
                if let Some(Value::UInt(chance)) = row.get("special_chance") {
                    at.at("special_chance")
                        .require(chance <= 10_000, "expected a chance from 0 to 10000")?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn valid_duration(value: f64) -> bool {
    value == -1.0 || (0.0..=604_800.0).contains(&value)
}

pub(super) fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    use ValueType as T;
    for (name, max, default, description) in [
        (
            "skills.range_margin",
            10.0,
            0.0,
            "Extra horizontal cast range in metres.",
        ),
        (
            "skills.range_tolerance",
            20.0,
            1.0,
            "Server cast range tolerance in metres.",
        ),
        (
            "skills.move_tolerance",
            2.0,
            0.1,
            "Movement tolerance while casting in metres.",
        ),
        (
            "skills.cooldown_tolerance",
            1.0,
            0.0,
            "Cooldown tolerance in seconds.",
        ),
        ("skills.global_cooldown", 10.0, 0.0, "Global cooldown in seconds."),
        (
            "skills.hit_report_early",
            2.0,
            0.3,
            "Early projectile report window in seconds.",
        ),
        (
            "skills.ground_hit_radius",
            20.0,
            2.0,
            "Ground hit report tolerance in metres.",
        ),
        (
            "skills.straight_wait",
            5.0,
            1.0,
            "How long the server waits for a straight shot's hit report after its landing, in seconds (SKS-038).",
        ),
        (
            "skills.auto_attack_gap",
            5.0,
            0.0,
            "Gap between automatic casts in seconds.",
        ),
        (
            "skills.stealth_despawn_delay",
            10.0,
            0.3,
            "Stealth despawn delay in seconds.",
        ),
        ("npc.cast_min", 10.0, 0.0, "Minimum NPC cast time in seconds."),
        (
            "npc.heal_notice_range",
            100.0,
            0.0,
            "NPC heal notice range in metres.",
        ),
    ] {
        schema.register(Entry::constant(name, T::float(0.0, max), default, description))?;
    }
    for (name, default, description) in [
        (
            "skills.range_target_radius",
            true,
            "Include the target radius in cast range.",
        ),
        (
            "skills.range_caster_radius",
            false,
            "Include the caster radius in cast range.",
        ),
        (
            "skills.area_target_radius",
            false,
            "Include the target radius in area selection.",
        ),
        (
            "skills.area_skip_protected",
            false,
            "Skip protected entities in area selection.",
        ),
        (
            "skills.whole_point",
            false,
            "Drop the fraction of an accepted aim point's x and z, toward 0 (SKS-050).",
        ),
        (
            "skills.miss_resets_cooldown",
            false,
            "Reset a skill cooldown on a miss.",
        ),
        (
            "skills.cast_while_protected",
            false,
            "Allow casting while protected.",
        ),
        ("skills.cooldowns_persist", true, "Save cooldowns across logout."),
        (
            "skills.busy_through_action",
            false,
            "Hold basic strikes and movement for the rest of the own cast action after fire (SKS-034, SKC-050).",
        ),
        (
            "skills.straight_shots",
            false,
            "Shots of motion point fly straight to where the target stood at the fire, hit any enemy they meet and land one by one (SKS-038).",
        ),
        (
            "skills.weapon_at_fire",
            true,
            "Check the weapon again at fire; when false, a weapon changed during the cast does not end it (SKS-036).",
        ),
        ("npc.skill_mp", false, "Charge NPCs mana for skills."),
        (
            "npc.cast_interruptible",
            false,
            "Allow hits to interrupt NPC casts.",
        ),
    ] {
        schema.register(Entry::switch(name, T::Bool, default, description))?;
    }
    schema.register(Entry::switch(
        "skills.interrupt_on",
        T::enumeration(&["hp_loss", "strikes_and_flagged"]),
        "hp_loss",
        "What rolls a cast's hit interruption: any hp loss to an enemy, or every enemy strike plus hits of skills flagged interrupts_casts (SKS-035, Q-1605).",
    ))?;
    schema.register(Entry::switch(
        "skills.auto_attack_on_fail",
        T::enumeration(&["stop", "continue"]),
        "stop",
        "After a failed automatic cast: stop auto-attack, or keep it on (SKS-039).",
    ))?;
    schema.register(Entry::switch(
        "skills.ground_flight_hits",
        T::enumeration(&["aim", "first"]),
        "aim",
        "A ground cast's projectile that meets an enemy: lands at the aim point, or at once on that enemy alone (SKS-038).",
    ))?;
    schema.register(Entry::switch(
        "skills.auto_attack_target_lost",
        T::enumeration(&["interrupt", "fires"]),
        "interrupt",
        "An automatic cast whose target dies or vanishes while it casts: interrupted, or fires where the target last was and hits nothing (SKS-039).",
    ))?;
    for (name, max, default, description) in [
        (
            "skills.background_max",
            8,
            4,
            "Maximum concurrent background casts.",
        ),
        (
            "skills.over_time_max",
            64,
            20,
            "Maximum periodic effects per entity.",
        ),
        (
            "skills.statuses_max",
            64,
            64,
            "Maximum status instances per entity.",
        ),
    ] {
        schema.register(Entry::constant(name, T::int(1, max), default, description))?;
    }
    let required = |name: &str, ty| RecordField {
        name: name.into(),
        ty,
        optional: false,
    };
    let ids = || T::list(T::int(0, i64::from(u16::MAX)), 0, 64);
    for entry in [
        Entry::constant(
            "skills.range_margin_ground",
            T::Optional(Box::new(T::float(0.0, 10.0))),
            ProfileValue::Unset,
            "Ground aim margin in metres, or use the general range margin.",
        ),
        Entry::constant(
            "skills.stun_status",
            T::Optional(Box::new(T::Symbol { max_len: 32 })),
            ProfileValue::Unset,
            "Status applied by a rule stun.",
        ),
        Entry::constant(
            "skills.auto_attack",
            T::list(
                T::Record(vec![
                    required("weapon_kinds", ids()),
                    required("classes", ids()),
                    required("skill", T::int(0, i64::from(u32::MAX))),
                    RecordField {
                        name: "hand".into(),
                        ty: T::enumeration(&["right", "left", "either"]),
                        optional: true,
                    },
                ]),
                0,
                32,
            ),
            ProfileValue::List(Vec::new()),
            "Ordered automatic skill casts by weapon kind and class.",
        ),
    ] {
        schema.register(entry)?;
    }
    Ok(())
}

// TBL-008 preserves the numeric types of annotated columns. Resolve those IDs
// at package validation alongside the native schema refs.
pub(super) fn validate_references(
    file: &str,
    name: &str,
    table: &Table,
    lookup: &mut impl FnMut(&str, cs_formats::table::KeyRef<'_>) -> Option<bool>,
) -> Result<(), String> {
    use cs_formats::table::KeyRef;
    let columns: &[(&str, &str)] = match name {
        super::npcs::NPC_COMBAT => &[
            ("cast_skill", SKILLS),
            ("special_skill", SKILLS),
            ("heal_skill", SKILLS),
        ],
        CLASS_CHANGES => &[("from", "classes"), ("to", "classes")],
        SKILLS | SKILL_TREES => &[("classes", "classes"), ("forms", "forms")],
        SKILL_PAGES => &[("classes", "classes")],
        SKILL_EFFECTS => &[("form", "forms"), ("cure_statuses", STATUSES)],
        _ => return Ok(()),
    };
    for row in table.rows() {
        for &(column, target) in columns {
            let mut check = |value| {
                if let Value::UInt(id) = value
                    && let Ok(id) = u32::try_from(id)
                    && lookup(target, KeyRef::U32(id)) == Some(false)
                {
                    return Err(format!(
                        "{file}: table {name}, row key {}, column {column}: missing key {id} in table {target}",
                        row.key()
                    ));
                }
                Ok(())
            };
            match row.get(column) {
                Some(Value::List(values)) => {
                    for value in values {
                        check(value)?;
                    }
                }
                Some(value) => check(value)?,
                None => {}
            }
        }
    }
    Ok(())
}
