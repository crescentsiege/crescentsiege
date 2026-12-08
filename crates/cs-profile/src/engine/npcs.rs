//! NPC, respawn and level tables (SVD-001 to SVD-004, SVD-030, SVD-040).

use std::collections::BTreeMap;

use cs_formats::table::{
    ColumnDef, ColumnType, FloatType, IntType, KeyRef, KeyType, ScalarType, Schema, Table, Value,
};
use cs_pack_core::Role;

use crate::{DeclareError, EngineTables};

pub const NPC_TEMPLATES: &str = "npc_templates";
pub const NPC_COMBAT: &str = "npc_combat";
pub const RESPAWN_POINTS: &str = "respawn_points";
pub const LEVELS: &str = "levels";

/// The required package role for these built-in tables.
pub fn table_role(name: &str) -> Option<Role> {
    match name {
        NPC_TEMPLATES | LEVELS => Some(Role::Both),
        _ if super::companion_tables::contains(name) => Some(Role::Both),
        NPC_COMBAT | RESPAWN_POINTS => Some(Role::Server),
        _ if super::item_server::TABLES.contains(&name) => Some(Role::Server),
        _ => super::skill_server::table_role(name)
            .or_else(|| super::c6::table_role(name))
            .or_else(|| super::c6_client::table_role(name))
            .or_else(|| super::merchant_tables::table_role(name)),
    }
}

pub fn register_tables(tables: &mut EngineTables) -> Result<(), DeclareError> {
    for (name, schema) in [
        (NPC_TEMPLATES, Schema::new(template_columns())),
        (NPC_COMBAT, Schema::new(combat_columns())),
        (
            RESPAWN_POINTS,
            Schema::with_unique_sets(respawn_columns(), vec![vec!["zone".into(), "nation".into()]]),
        ),
        (
            LEVELS,
            Schema::new(vec![
                // TBL-004 represents a narrow key as a bounded u32.
                bounded_int("level", IntType::U32, 1, Some(1000)).key(),
                integer("experience", IntType::U64),
            ]),
        ),
    ] {
        let schema = schema.map_err(|error| DeclareError::Schema {
            table: name.to_owned(),
            error,
        })?;
        tables.declare(name, schema)?;
    }
    super::item_server::register_tables(tables)?;
    super::companion_tables::register_tables(tables)
}

fn template_columns() -> Vec<ColumnDef> {
    use IntType::{U8, U16, U32};

    vec![
        bounded_int("id", U32, 1, None).key(),
        text("name"),
        enumeration("kind", &["npc", "monster"]).with_default("monster"),
        integer("type", U8).with_default(0),
        reference("look", super::looks::LOOKS).nullable(),
        float("scale", 0.01, 100.0, 1.0),
        integer("marker_class", U8).with_default(0),
        text("title"),
        integer("nation", U8).with_default(0),
        integer("level", U16).with_default(1),
        float("walk_speed", 0.0, 50.0, 2.0),
        float("run_speed", 0.0, 50.0, 5.0),
        float("body_radius", 0.0, 100.0, 0.5),
        // The radius players' strikes measure to (WLD-080), sent as `EntitySpawn.reach_radius`;
        // null uses `body_radius` (SVD-001, Q-1561).
        bounded_float("reach_radius", 0.0, 100.0).nullable(),
        integer("weapon_right", U32).nullable(),
        integer("weapon_left", U32).nullable(),
        integer("zone_object", U32).nullable(),
        boolean("attackable", true),
    ]
}

fn combat_columns() -> Vec<ColumnDef> {
    use IntType::{I32, U16, U32, U64};

    vec![
        reference("id", NPC_TEMPLATES).key(),
        bounded_int("hp_max", U32, 1, None).with_default(100),
        integer("mp_max", U32).with_default(0),
        bounded_int("attack", I32, 0, None).with_default(10),
        integer("defence", I32).with_default(0),
        bounded_int("accuracy", I32, 0, None).with_default(100),
        bounded_int("evasion", I32, 0, None).with_default(100),
        float("attack_interval", 0.1, 60.0, 2.0),
        float("attack_range", 0.0, 200.0, 2.0),
        float("cast_time", 0.0, 10.0, 0.0),
        float("search_range", 0.0, 200.0, 0.0),
        float("chase_range", 0.0, 500.0, 30.0),
        float("idle_time", 0.1, 600.0, 5.0),
        enumeration(
            "aggression",
            &["peaceful", "passive", "passive_family", "aggressive"],
        )
        .with_default("passive"),
        integer("family", U16).with_default(0),
        enumeration("attack_style", &["melee", "ranged"]).with_default("melee"),
        ColumnDef::scalar(
            "flags",
            ScalarType::flags(&[
                "boss",
                "guard",
                "healer",
                "object",
                "invulnerable",
                "grid_chase",
                "strike_while_tracing",
                "fight_in_range",
                "ignore_players",
                "ranged_in_outer_range",
                "reserve_slot",
            ]),
        )
        .with_default(Vec::<String>::new()),
        integer("experience", U64).with_default(0),
        integer("menu", U16).nullable(),
        integer("shop", U32).nullable(),
        integer("service", U16).nullable(),
        enumeration(
            "feature",
            &[
                "board",
                "election",
                "treasury",
                "castle_guard",
                "castle_admin",
                "cloaks",
                "arenas",
                "map_vote",
            ],
        )
        .nullable(),
        enumeration(
            "talk",
            &[
                "auto",
                "event",
                "quests",
                "class_change",
                "warp_list",
                "action",
                "none",
            ],
        )
        .with_default("auto"),
        integer("talk_arg", U32).with_default(0),
        text("quest_text"),
        text("dialogue_title"),
        integer("repair_percent", U16).with_default(100),
        integer("drop_table", U32).nullable(),
        integer("money_min", U64).with_default(0),
        integer("money_max", U64).with_default(0),
        integer("cast_skill", U32).nullable(),
        integer("special_skill", U32).nullable(),
        integer("special_chance", U16).with_default(0),
        boolean("special_area", false),
        float("special_delay", 0.0, 10.0, 0.0),
        integer("heal_skill", U32).nullable(),
    ]
}

fn respawn_columns() -> Vec<ColumnDef> {
    let zones = super::zone::ZONES;
    vec![
        integer("id", IntType::U32).key(),
        reference("zone", zones),
        integer("nation", IntType::U8),
        reference("to_zone", zones).nullable(),
        ColumnDef::new(
            "area",
            ColumnType::Array {
                item: ScalarType::float(FloatType::F32),
                len: 4,
            },
        ),
        boolean("whole_metres", false),
        ColumnDef::scalar("heading", ScalarType::float(FloatType::F32)).nullable(),
    ]
}

fn integer(name: &str, ty: IntType) -> ColumnDef {
    ColumnDef::scalar(name, ScalarType::int(ty))
}

fn bounded_int(name: &str, ty: IntType, min: i128, max: Option<i128>) -> ColumnDef {
    ColumnDef::scalar(
        name,
        ScalarType::Int {
            ty,
            min: Some(min),
            max,
        },
    )
}

fn float(name: &str, min: f32, max: f32, default: f64) -> ColumnDef {
    bounded_float(name, min, max).with_default(default)
}

fn bounded_float(name: &str, min: f32, max: f32) -> ColumnDef {
    ColumnDef::scalar(
        name,
        ScalarType::Float {
            ty: FloatType::F32,
            min: Some(f64::from(min)),
            max: Some(f64::from(max)),
        },
    )
}

fn enumeration(name: &str, values: &[&str]) -> ColumnDef {
    ColumnDef::scalar(name, ScalarType::enumeration(values))
}

fn reference(name: &str, target: &str) -> ColumnDef {
    ColumnDef::scalar(name, ScalarType::reference(target, KeyType::U32))
}

fn text(name: &str) -> ColumnDef {
    ColumnDef::scalar(name, ScalarType::Text).nullable()
}

fn boolean(name: &str, default: bool) -> ColumnDef {
    ColumnDef::scalar(name, ScalarType::Bool).with_default(default)
}

/// Checks NPC and level invariants after the generic schema checks. The lookup returns
/// `None` when the caller cannot resolve a table in its current package scope.
pub fn validate_table(
    file: &str,
    name: &str,
    table: &Table,
    mut lookup: impl FnMut(&str, KeyRef<'_>) -> Option<bool>,
) -> Result<(), String> {
    if super::item_server::TABLES.contains(&name) {
        return super::item_server::validate_table(file, name, table, &mut lookup);
    }
    super::skill_server::validate_references(file, name, table, &mut lookup)?;
    super::c6::validate_table_references(file, name, table, &mut lookup)?;
    super::c6_client::validate(file, name, table).map_err(|problem| problem.to_string())?;
    super::merchant_tables::validate(name, table).map_err(|problem| problem.to_string())?;
    let mut respawns = BTreeMap::new();
    for (index, row) in table.rows().enumerate() {
        let bad = |column: &str, message: &str| {
            format!(
                "{file}: table {name}, row key {}, column {column}: {message}",
                row.key()
            )
        };
        match name {
            NPC_TEMPLATES => {
                if lookup(NPC_COMBAT, row.key()) == Some(false) {
                    return Err(bad("id", "no matching npc_combat row"));
                }
            }
            NPC_COMBAT => {
                if lookup(NPC_TEMPLATES, row.key()) == Some(false) {
                    return Err(bad("id", "no matching npc_templates row"));
                }
                if let Some(Value::Flags(flags)) = row.get("flags") {
                    if flags.contains("object")
                        && !matches!(row.get("aggression"), Some(Value::Enum { name: "peaceful", .. }))
                    {
                        return Err(bad("aggression", "object requires peaceful aggression"));
                    }
                    if flags.contains("healer")
                        && !["search_range", "attack_range"]
                            .into_iter()
                            .any(|column| matches!(row.get(column), Some(Value::F32(value)) if value > 0.0))
                    {
                        return Err(bad(
                            "search_range",
                            "healer requires a positive search_range or attack_range",
                        ));
                    }
                }
                if matches!((row.get("money_min"), row.get("money_max")),
                    (Some(Value::UInt(min)), Some(Value::UInt(max))) if min > max)
                {
                    return Err(bad("money_min", "money_min exceeds money_max"));
                }
                check_references(&row, &ITEM_REFS, &mut lookup)
                    .map_err(|(column, message)| bad(column, &message))?;
                // Menus and services can live in another package. Check them when the lookup can resolve them.
                check_references(&row, &COMPANION_REFS, &mut lookup)
                    .map_err(|(column, message)| bad(column, &message))?;
                // SVD-004 deferred checks:
                // talk = event and quests with a fallback -> global/reachable zone event sets.
                // talk = warp_list -> a warp group in a zone where the template spawns.
            }
            RESPAWN_POINTS => {
                // Source compilation checks the schema's unique set. Recheck precompiled inputs.
                if let (Some(Value::UInt(zone)), Some(Value::UInt(nation))) =
                    (row.get("zone"), row.get("nation"))
                    && let Some(first) = respawns.insert((zone, nation), row.key())
                {
                    return Err(bad(
                        "nation",
                        &format!("duplicate (zone, nation), first used by row key {first}"),
                    ));
                }
            }
            LEVELS => {
                if row.key() != KeyRef::U32(u32::try_from(index + 1).unwrap_or_default()) {
                    return Err(bad("level", &format!("expected consecutive level {}", index + 1)));
                }
            }
            _ => break,
        }
    }
    Ok(())
}

const ITEM_REFS: [(&str, &str); 2] = [
    ("shop", super::item_server::SHOPS),
    ("drop_table", super::item_server::DROP_TABLES),
];

const COMPANION_REFS: [(&str, &str); 2] = [
    ("menu", super::companion_tables::NPC_MENUS),
    ("service", super::companion_tables::ITEM_SERVICES),
];

const LATER_REFS: [(&str, &str); 3] = [
    ("cast_skill", "skills"),
    ("special_skill", "skills"),
    ("heal_skill", "skills"),
];

fn check_references<'a>(
    row: &cs_formats::table::RowRef<'_>,
    references: &'a [(&str, &str)],
    lookup: &mut impl FnMut(&str, KeyRef<'_>) -> Option<bool>,
) -> Result<(), (&'a str, String)> {
    for &(column, target) in references {
        if let Some(Value::UInt(id)) = row.get(column) {
            let key = KeyRef::U32(id as u32);
            if lookup(target, key) == Some(false) {
                return Err((column, format!("missing key {key} in table {target}")));
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_compiled_references(
    profile: &crate::Profile,
    source: &dyn crate::ProfileSource,
    problems: &mut Vec<crate::Problem>,
) {
    if !source.is_complete() || profile.tables().schema(NPC_COMBAT).is_none() {
        return;
    }
    let mut open = |name| match profile.tables().open_from(source, name) {
        Ok(table) => Some(table),
        Err(
            crate::TableOpenError::Source {
                error: crate::SourceError::NotFound(_),
                ..
            }
            | crate::TableOpenError::UnknownTable(_),
        ) => None,
        Err(error) => {
            problems.push(crate::Problem::file(
                &crate::compiled_table_id(name),
                crate::ProblemKind::Invalid(error.to_string()),
            ));
            None
        }
    };
    let Some(combat) = open(NPC_COMBAT) else {
        return;
    };
    let mut targets = BTreeMap::new();
    for (column, target) in ITEM_REFS.into_iter().chain(COMPANION_REFS).chain(LATER_REFS) {
        if combat
            .rows()
            .any(|row| matches!(row.get(column), Some(Value::UInt(_))))
        {
            targets.entry(target).or_insert_with(|| open(target));
        }
    }
    for row in combat.rows() {
        let mut lookup = |target: &str, key: KeyRef<'_>| {
            targets
                .get(target)?
                .as_ref()
                .map(|table| table.find(key).is_some())
        };
        if let Err((column, message)) = check_references(&row, &ITEM_REFS, &mut lookup)
            .and_then(|()| check_references(&row, &COMPANION_REFS, &mut lookup))
            .and_then(|()| check_references(&row, &LATER_REFS, &mut lookup))
        {
            problems.push(crate::Problem::key(
                &crate::compiled_table_id(NPC_COMBAT),
                &format!("row {}.{column}", row.key()),
                crate::ProblemKind::Invalid(message),
            ));
            return;
        }
    }
}
