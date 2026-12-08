//! Release checks that need multiple rows or assets (SVD-002 to SVD-004, SVD-030, SVD-040).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use cs_formats::table::{KeyRef, KeyType, RowRef, ScalarType, Table, Value};
use cs_profile::engine::npcs::{LEVELS, NPC_COMBAT, NPC_TEMPLATES};
use cs_profile::engine::skill_server::{
    CLASS_CHANGES, SKILL_EFFECTS, SKILL_PAGES, SKILL_TREES, SKILLS, STATUSES,
};
use cs_profile::{Profile, compiled_table_id};
use cs_storage::ZoneId;

use crate::content::{ContentDiagnostics, ContentProblem, HostedZone};

use super::MODEL_TABLES;

/// SVD-001 (Q-1561): the bounds of `npc_templates.reach_radius`, in metres.
const REACH_RADIUS_RANGE: std::ops::RangeInclusive<f32> = 0.0..=100.0;

const COMBAT_REFERENCES: [(&str, &str); 4] = [
    ("menu", "npc_menus"),
    ("shop", "shops"),
    ("service", "item_services"),
    ("drop_table", "drop_tables"),
];

// SKS-010 also covers numeric IDs that do not use the CSTBL ref type.
const SKILL_REFERENCES: &[(&str, &str, &str)] = &[
    (NPC_COMBAT, "cast_skill", SKILLS),
    (NPC_COMBAT, "special_skill", SKILLS),
    (NPC_COMBAT, "heal_skill", SKILLS),
    (SKILLS, "classes", "classes"),
    (SKILLS, "forms", "forms"),
    (SKILL_TREES, "classes", "classes"),
    (SKILL_TREES, "forms", "forms"),
    (SKILL_PAGES, "classes", "classes"),
    ("forms", "classes", "classes"),
    (CLASS_CHANGES, "from", "classes"),
    (CLASS_CHANGES, "to", "classes"),
    (SKILL_EFFECTS, "form", "forms"),
    (SKILL_EFFECTS, "cure_statuses", STATUSES),
];

/// Targets read by reference checks, including client-only tables such as looks.
pub(crate) fn reference_targets(tables: &BTreeMap<String, Arc<Table>>) -> BTreeSet<&str> {
    let mut targets: BTreeSet<_> = MODEL_TABLES
        .into_iter()
        .filter_map(|name| tables.get(name))
        .flat_map(|table| table.schema().columns())
        .filter_map(|column| match column.ty.item() {
            ScalarType::Ref { table, .. } => Some(table.as_str()),
            _ => None,
        })
        .collect();
    if tables.contains_key(NPC_COMBAT) {
        targets.extend(COMBAT_REFERENCES.map(|(_, target)| target));
    }
    targets.extend(
        SKILL_REFERENCES
            .iter()
            .filter(|(name, _, _)| tables.contains_key(*name))
            .map(|(_, _, target)| *target),
    );
    targets
}

pub(crate) fn check_table_references(
    tables: &BTreeMap<String, Arc<Table>>,
    client_targets: &BTreeMap<String, Table>,
    diagnostics: &mut ContentDiagnostics,
) {
    let ContentDiagnostics { problems, warnings } = diagnostics;
    let target = |name| {
        tables
            .get(name)
            .map(Arc::as_ref)
            .or_else(|| client_targets.get(name))
    };
    for name in MODEL_TABLES {
        let Some(table) = tables.get(name) else { continue };
        let refs: Vec<_> = table
            .schema()
            .columns()
            .iter()
            .filter_map(|column| match column.ty.item() {
                ScalarType::Ref { table, key_type } => Some((
                    column.name.as_str(),
                    *key_type,
                    table.as_str(),
                    target(table.as_str()),
                )),
                _ => None,
            })
            .collect();
        for row in table.rows() {
            for &(column, key_type, target_name, target_table) in &refs {
                check_column_reference(problems, name, row, column, key_type, target_name, target_table);
            }
        }
    }

    for &(name, column, target_name) in SKILL_REFERENCES {
        if let Some(table) = tables.get(name) {
            let target_table = target(target_name);
            for row in table.rows() {
                check_column_reference(
                    problems,
                    name,
                    row,
                    column,
                    KeyType::U32,
                    target_name,
                    target_table,
                );
            }
        }
    }

    if let Some(combat) = tables.get(NPC_COMBAT) {
        for (column, target_name) in COMBAT_REFERENCES {
            let target_table = target(target_name);
            let mut deferred = false;
            for row in combat.rows() {
                let Some(Value::UInt(value)) = row.get(column) else {
                    continue;
                };
                let Some(target_table) = target_table else {
                    deferred = true;
                    break;
                };
                if let Some(key) = unresolved(Value::UInt(value), KeyType::U32, Some(target_table)) {
                    missing_key(problems, NPC_COMBAT, row, column, target_name, key);
                }
            }
            if deferred {
                combat_warning(warnings, column, target_name);
            }
        }
    }
}

fn check_column_reference(
    problems: &mut Vec<ContentProblem>,
    name: &str,
    row: RowRef<'_>,
    column: &str,
    key_type: KeyType,
    target_name: &str,
    target_table: Option<&Table>,
) {
    let Some(value) = row.get(column) else { return };
    match value {
        Value::List(values) => {
            for (i, value) in values.into_iter().enumerate() {
                if let Some(key) = unresolved(value, key_type, target_table) {
                    missing_key(problems, name, row, &format!("{column}[{i}]"), target_name, key);
                }
            }
        }
        value => {
            if let Some(key) = unresolved(value, key_type, target_table) {
                missing_key(problems, name, row, column, target_name, key);
            }
        }
    }
}

fn unresolved<'a>(value: Value<'a>, key_type: KeyType, target: Option<&Table>) -> Option<KeyRef<'a>> {
    let key = match (key_type, value) {
        (KeyType::U32, Value::UInt(value)) => KeyRef::U32(u32::try_from(value).ok()?),
        (KeyType::I32, Value::Int(value)) => KeyRef::I32(i32::try_from(value).ok()?),
        (KeyType::U64, Value::UInt(value)) => KeyRef::U64(value),
        (KeyType::String, Value::Str(value)) => KeyRef::Str(value),
        _ => return None,
    };
    target
        .is_none_or(|table| table.find(key).is_none())
        .then_some(key)
}

fn missing_key(
    problems: &mut Vec<ContentProblem>,
    name: &str,
    row: RowRef<'_>,
    column: &str,
    target: &str,
    key: KeyRef<'_>,
) {
    let message = format!("missing key {key} in {}", compiled_table_id(target));
    row_problem(problems, name, row, column, message);
}

fn row_problem(
    problems: &mut Vec<ContentProblem>,
    name: &str,
    row: RowRef<'_>,
    column: &str,
    message: impl std::fmt::Display,
) {
    problems.push(ContentProblem::asset(
        compiled_table_id(name),
        format!("row key {}, column {column}: {message}", row.key()),
    ));
}

pub(super) fn check_rows(
    tables: &BTreeMap<String, Arc<Table>>,
    hosted: &BTreeMap<ZoneId, HostedZone>,
    profile: &Profile,
    diagnostics: &mut ContentDiagnostics,
) {
    let problems = &mut diagnostics.problems;
    if let (Some(templates), Some(combat)) = (
        profile.tables().schema(NPC_TEMPLATES),
        profile.tables().schema(NPC_COMBAT),
    ) {
        // The shared key identifies the same NPC in both rows (SVD-002).
        for column in templates.columns() {
            if column.name != "id" && combat.column(&column.name).is_some() {
                problems.push(ContentProblem::release(format!(
                    "column {} appears in both npc_templates and npc_combat (WLD-110)",
                    column.name
                )));
            }
        }
    }
    for name in MODEL_TABLES {
        if let Some(table) = tables.get(name) {
            check_unique_sets(table, name, problems);
            if matches!(
                name,
                SKILLS | SKILL_EFFECTS | STATUSES | SKILL_TREES | SKILL_PAGES | CLASS_CHANGES | NPC_COMBAT
            ) && let Err(error) = cs_profile::engine::front::validate_table(name, table)
            {
                problems.push(ContentProblem::release(error.to_string()));
            }
        }
    }
    let templates = tables.get(NPC_TEMPLATES);
    let combat = tables.get(NPC_COMBAT);
    if let Some(templates) = templates {
        for row in templates.rows() {
            if combat.is_none_or(|table| table.find(row.key()).is_none()) {
                missing_key(problems, NPC_TEMPLATES, row, "id", NPC_COMBAT, row.key());
            }
            check_template_row(row, problems);
        }
    }
    if let Some(combat) = combat {
        for row in combat.rows() {
            check_combat_row(row, problems);
        }
    }
    if let Some(levels) = tables.get(LEVELS) {
        let mut expected = 1;
        for row in levels.rows() {
            if let KeyRef::U32(level) = row.key() {
                if level != expected {
                    row_problem(
                        problems,
                        LEVELS,
                        row,
                        "level",
                        format!("expected consecutive level {expected}"),
                    );
                }
                let Some(next) = level.checked_add(1) else {
                    row_problem(
                        problems,
                        LEVELS,
                        row,
                        "level",
                        "level has no representable successor",
                    );
                    break;
                };
                expected = next;
            }
        }
    }
    if let Some(combat) = combat {
        cs_server_data::zones::check_warp_groups(
            combat,
            hosted.values().map(|zone| zone.data.as_ref()),
            false,
            diagnostics,
        );
    }
}

/// SVD-001: a template's `reach_radius`, when the schema has it (the engine's, or a profile's
/// extension whose own bounds may be wider), is null or within 0–100 m like `body_radius`.
pub(super) fn check_template_row(row: RowRef<'_>, problems: &mut Vec<ContentProblem>) {
    match row.get("reach_radius") {
        None | Some(Value::Null) => {}
        Some(Value::F32(radius)) if REACH_RADIUS_RANGE.contains(&radius) => {}
        Some(value) => row_problem(
            problems,
            NPC_TEMPLATES,
            row,
            "reach_radius",
            format!(
                "must be null or an f32 within {}–{} m, found {value:?} (SVD-001)",
                REACH_RADIUS_RANGE.start(),
                REACH_RADIUS_RANGE.end()
            ),
        ),
    }
}

fn check_combat_row(row: RowRef<'_>, problems: &mut Vec<ContentProblem>) {
    if matches!(row.get("feature"), Some(Value::Enum { .. }))
        && matches!(row.get("menu"), None | Some(Value::Null))
        && matches!(row.get("talk"), Some(Value::Enum { name: "none", .. }))
    {
        row_problem(
            problems,
            NPC_COMBAT,
            row,
            "talk",
            "talk = none prevents the NPC template from opening its feature without a menu (WAR-007/Q-1030)",
        );
    }
    if let Some(Value::Flags(flags)) = row.get("flags") {
        if flags.contains("object")
            && !matches!(row.get("aggression"), Some(Value::Enum { name: "peaceful", .. }))
        {
            row_problem(
                problems,
                NPC_COMBAT,
                row,
                "aggression",
                "object requires peaceful aggression",
            );
        }
        if flags.contains("healer")
            && !["search_range", "attack_range"]
                .into_iter()
                .any(|column| matches!(row.get(column), Some(Value::F32(range)) if range > 0.0))
        {
            row_problem(
                problems,
                NPC_COMBAT,
                row,
                "search_range",
                "healer requires a positive search_range or attack_range",
            );
        }
    }
    if matches!((row.get("money_min"), row.get("money_max")),
        (Some(Value::UInt(min)), Some(Value::UInt(max))) if min > max)
    {
        row_problem(
            problems,
            NPC_COMBAT,
            row,
            "money_min",
            "money_min exceeds money_max",
        );
    }
}

fn combat_warning(warnings: &mut Vec<ContentProblem>, column: &str, target: &str) {
    warnings.push(ContentProblem::asset(
        compiled_table_id(NPC_COMBAT),
        format!("column {column}: reference check deferred, {target} unavailable (SVD-004)"),
    ));
}

fn check_unique_sets(table: &Table, name: &str, problems: &mut Vec<ContentProblem>) {
    for set in table.schema().unique_sets() {
        let mut seen = HashMap::new();
        for row in table.rows() {
            let tuple: Option<Vec<_>> = set.iter().map(|column| unique_value(row.get(column)?)).collect();
            let Some(tuple) = tuple else { continue };
            match seen.entry(tuple) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(row.key());
                }
                std::collections::hash_map::Entry::Occupied(entry) => {
                    let column = set.join(", ");
                    row_problem(
                        problems,
                        name,
                        row,
                        &column,
                        format!("duplicate unique set; first used by row key {}", entry.get()),
                    );
                }
            }
        }
    }
}

#[derive(PartialEq, Eq, Hash)]
enum UniqueValue<'a> {
    Bool(bool),
    Int(i64),
    UInt(u64),
    Str(&'a str),
    List(Vec<Self>),
}

fn unique_value(value: Value<'_>) -> Option<UniqueValue<'_>> {
    Some(match value {
        Value::Null => return None,
        Value::Bool(value) => UniqueValue::Bool(value),
        Value::Int(value) => UniqueValue::Int(value),
        Value::UInt(value) => UniqueValue::UInt(value),
        Value::F32(value) => UniqueValue::UInt(if value == 0.0 {
            0
        } else {
            u64::from(value.to_bits())
        }),
        Value::F64(value) => UniqueValue::UInt(if value == 0.0 { 0 } else { value.to_bits() }),
        Value::Str(value) | Value::Text(value) | Value::Asset(value) => UniqueValue::Str(value),
        Value::Enum { index, .. } => UniqueValue::UInt(u64::from(index)),
        Value::Flags(flags) => UniqueValue::UInt(flags.bits()),
        Value::List(values) => {
            UniqueValue::List(values.into_iter().map(unique_value).collect::<Option<_>>()?)
        }
    })
}
