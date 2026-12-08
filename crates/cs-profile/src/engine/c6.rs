//! Quest, clan and war declarations (NQS-040–042, NQS-113, CSS-010–011, CSS-090,
//! WAR-002, WAR-005–006, WAR-105, BLS-030, CSC-013).

use std::collections::BTreeMap;

use cs_formats::table::{RowRef, Schema, Table, Value, ids};
use cs_pack_core::Role;

use crate::{DeclareError, EngineTables, Profile, ProfileValue};

use super::front::{Check, Checked};

pub(crate) mod profile;
pub use profile::register_profile;

struct Declaration {
    name: &'static str,
    schema: &'static str,
    role: Role,
    max_rows: usize,
}

macro_rules! table {
    ($name:literal, $role:ident, $max:literal) => {
        Declaration {
            name: $name,
            schema: include_str!(concat!("c6/", $name, ".toml")),
            role: Role::$role,
            max_rows: $max,
        }
    };
}

const TABLES: &[Declaration] = &[
    table!("quests", Both, 65_535),
    table!("quest_steps", Both, 262_144),
    table!("quest_scripts", Server, 65_535),
    table!("schedules", Server, 1_024),
    table!("clan_duties", Both, 32),
    table!("clan_tiers", Both, 32),
    table!("rankings", Server, 32),
    table!("hostility_areas", Both, 64),
    table!("nation_homes", Server, 64),
    table!("clan_cloak_prices", Server, 4_096),
    table!("war_objectives", Both, 4_096),
    table!("war_waves", Server, 4_096),
    table!("clan_cloaks", Both, 4_096),
];

/// Registers the quest, clan and war table schemas.
pub fn register_tables(tables: &mut EngineTables) -> Result<(), DeclareError> {
    for entry in TABLES {
        let schema = Schema::from_toml(entry.schema).map_err(|error| DeclareError::Schema {
            table: entry.name.into(),
            error,
        })?;
        tables.declare(entry.name, schema)?;
    }
    Ok(())
}

pub(super) fn table_role(name: &str) -> Option<Role> {
    TABLES
        .iter()
        .find(|table| table.name == name)
        .map(|table| table.role)
}

pub(super) fn validate_table(name: &str, table: &Table) -> Checked {
    let Some(entry) = TABLES.iter().find(|table| table.name == name) else {
        return Ok(());
    };
    let file = crate::compiled_table_id(name);
    let check = Check::root(&file);
    if let Some(row) = table.row(entry.max_rows) {
        return Err(check
            .at(row.key())
            .error(format!("at most {} rows", entry.max_rows)));
    }
    for row in table.rows() {
        let at = check.at(row.key());
        let uint = |key| match row.get(key) {
            Some(Value::UInt(n)) => n,
            _ => 0,
        };
        let label = |key| match row.get(key) {
            Some(Value::Enum { name, .. } | Value::Str(name)) => name,
            _ => "",
        };
        match name {
            "schedules" => {
                let (column, valid) = match label("when") {
                    "every" => ("every", uint("every") >= 10),
                    "daily" | "weekly" => ("at", uint("at") < 86_400),
                    "game_day" => ("at", uint("at") < 24),
                    "game_hour" => ("at", uint("at") == 0),
                    _ => return Err(at.at("when").error("unknown schedule kind")),
                };
                at.at(column)
                    .require(valid, "invalid time for this schedule kind")?;
                if let (Some(Value::Int(from)), Some(Value::Int(until))) = (row.get("from"), row.get("until"))
                {
                    at.at("until").require(from <= until, "must follow from")?;
                }
                if label("action") == "notice" {
                    at.at("kind")
                        .require(ids::is_valid_symbol(label("kind")), "expected a notice kind")?;
                    at.at("text").require(
                        !matches!(row.get("text"), Some(Value::Null)),
                        "expected notice text",
                    )?;
                } else {
                    at.at("event").require(
                        !matches!(row.get("event"), Some(Value::Null)),
                        "expected an event ID",
                    )?;
                }
            }
            "rankings" => {
                let clan = label("subject") == "clan";
                for column in ["score", "tiebreak"] {
                    let value = label(column);
                    if column == "tiebreak" && matches!(row.get(column), Some(Value::Null)) {
                        continue;
                    }
                    let valid = if clan {
                        matches!(value, "points" | "members" | "grade")
                    } else {
                        matches!(value, "level" | "experience")
                            || is_war_score(value)
                            || ["stat.", "counter."]
                                .iter()
                                .any(|prefix| value.strip_prefix(prefix).is_some_and(ids::is_valid_symbol))
                    };
                    at.at(column)
                        .require(valid, "invalid ranking key for this subject")?;
                }
            }
            "nation_homes" | "war_objectives" => {
                if let Some(Value::List(area)) = row.get("area") {
                    let mut coordinates = area.iter();
                    if let (
                        Some(Value::F32(x0)),
                        Some(Value::F32(z0)),
                        Some(Value::F32(x1)),
                        Some(Value::F32(z1)),
                    ) = (
                        coordinates.next(),
                        coordinates.next(),
                        coordinates.next(),
                        coordinates.next(),
                    ) {
                        at.at("area")
                            .require(x0 <= x1 && z0 <= z1, "reversed rectangle bounds")?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn is_war_score(value: &str) -> bool {
    value
        .strip_prefix("war.")
        .and_then(|value| value.split_once('.'))
        .is_some_and(|(id, suffix)| {
            id.parse::<u16>().is_ok_and(|id| id != 0) && matches!(suffix, "kills" | "points")
        })
}

pub(super) fn validate_table_references(
    file: &str,
    name: &str,
    table: &Table,
    lookup: &mut impl FnMut(&str, cs_formats::table::KeyRef<'_>) -> Option<bool>,
) -> Result<(), String> {
    use cs_formats::table::KeyRef;

    if !matches!(name, "quests" | "quest_steps") {
        return Ok(());
    }
    for row in table.rows() {
        let missing = |column: &str, target: &str, id: u32| {
            format!(
                "{file}: table {name}, row key {}, column {column}: missing {target} key {id}",
                row.key()
            )
        };
        if let Some(Value::UInt(id)) = row.get("portrait")
            && let Ok(id) = u32::try_from(id)
            && id != 0
            && lookup("portraits", KeyRef::U32(id)) == Some(false)
        {
            return Err(missing("portrait", "portraits", id));
        }
    }
    Ok(())
}

/// Checks the full item numbers in quest needs and rewards (MAP-547).
pub fn validate_quest_item_references(
    profile: &Profile,
    file: &str,
    table: &Table,
    items: Option<&Table>,
    variants: Option<&Table>,
) -> Result<(), String> {
    use super::items::{MISSING_VARIANT, VARIANT_DIVISOR, resolve_rows};

    let divisor = profile
        .int(VARIANT_DIVISOR)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or_default();
    let fallback = profile.str(MISSING_VARIANT) == Some("base");
    for row in table.rows() {
        for column in ["needs", "rewards", "kills"] {
            let Some(Value::List(entries)) = row.get(column) else {
                continue;
            };
            for (index, record) in entries.iter().enumerate() {
                let Some(fields) = record.record_fields() else {
                    continue;
                };
                let mut item_kind = false;
                let mut item_id = 0;
                for (field, value) in fields {
                    match (field, value) {
                        ("kind", Value::Enum { name: "item", .. }) => item_kind = true,
                        ("item", Value::UInt(id)) => item_id = u32::try_from(*id).unwrap_or_default(),
                        _ => {}
                    }
                }
                if (item_kind || column == "kills" && item_id != 0)
                    && let Err(error) = resolve_rows(items, variants, divisor, fallback, item_id)
                {
                    return Err(format!(
                        "{file}: row key {}, column {column}[{index}].item: {error}",
                        row.key()
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Checks the war and zone columns of a wave or objective table against the loaded definitions.
///
/// # Errors
/// Reports the first row with an unknown war or a zone outside that war.
pub fn validate_war_references(profile: &Profile, file: &str, table: &Table) -> Result<(), String> {
    let wars = war_zones(profile);
    for row in table.rows() {
        if let Some((column, reason)) = war_reference_error(row, &wars) {
            return Err(format!(
                "{file}: row key {}, column {column:?}: {reason}",
                row.key()
            ));
        }
    }
    Ok(())
}

fn war_zones(profile: &Profile) -> BTreeMap<i64, &[ProfileValue]> {
    profile
        .list("war.definitions")
        .unwrap_or_default()
        .iter()
        .filter_map(|war| match war {
            ProfileValue::Record(fields) => match (fields.get("id"), fields.get("zones")) {
                (Some(ProfileValue::Int(id)), Some(ProfileValue::List(zones))) => {
                    Some((*id, zones.as_slice()))
                }
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn war_reference_error(
    row: RowRef<'_>,
    wars: &BTreeMap<i64, &[ProfileValue]>,
) -> Option<(&'static str, String)> {
    let Some(Value::UInt(war)) = row.get("war") else {
        return None;
    };
    let Some(zones) = i64::try_from(war).ok().and_then(|id| wars.get(&id)) else {
        return Some(("war", format!("unknown war {war}")));
    };
    if let Some(Value::UInt(zone)) = row.get("zone")
        && !i64::try_from(zone).is_ok_and(|zone| zones.contains(&ProfileValue::Int(zone)))
    {
        return Some(("zone", format!("zone {zone} does not belong to war {war}")));
    }
    None
}

/// Checks references that depend on the resolved profile rather than a table key alone.
pub(crate) fn validate_compiled_references(
    profile: &crate::Profile,
    source: &dyn crate::ProfileSource,
    problems: &mut Vec<crate::Problem>,
) {
    use crate::{SourceError, TableOpenError};
    use cs_formats::events::{self, EventSet};
    use cs_formats::table::KeyRef;

    if !source.is_complete() {
        return;
    }
    let mut open = |name| match profile.tables().open_from(source, name) {
        Ok(table) => Some(table),
        Err(
            TableOpenError::Source {
                error: SourceError::NotFound(_),
                ..
            }
            | TableOpenError::UnknownTable(_),
        ) => None,
        Err(error) => {
            problems.push(crate::Problem::file(
                &crate::compiled_table_id(name),
                crate::ProblemKind::Invalid(error.to_string()),
            ));
            None
        }
    };

    let duties = open("clan_duties");
    let tiers = open("clan_tiers");
    // `hostility` has no engine default rows: the row is checked when the release carries the table.
    let missing_hostility = profile
        .int("arena.hostility")
        .and_then(|id| u32::try_from(id).ok())
        .filter(|&id| {
            open(super::zone::HOSTILITY).is_some_and(|table| table.find(KeyRef::U32(id)).is_none())
        });
    let schedules = open("schedules");
    let waves = open("war_waves");
    let objectives = open("war_objectives");
    let quests = open("quests");
    let steps = open("quest_steps");
    let wave_templates = waves
        .as_ref()
        .filter(|table| !table.is_empty())
        .and_then(|_| open(super::npcs::NPC_TEMPLATES));
    if let Some(steps) = steps.as_ref().filter(|table| !table.is_empty()) {
        // A source without compiled `items` (MAP-547) can't resolve any item number: skip the check, as the
        // packer's full-store paths make it where every table is known.
        if let Some(items) = open(super::items::ITEMS) {
            let variants = open(super::items::ITEM_VARIANTS);
            let file = crate::compiled_table_id("quest_steps");
            if let Err(error) =
                validate_quest_item_references(profile, &file, steps, Some(&items), variants.as_ref())
            {
                problems.push(crate::Problem::file(&file, crate::ProblemKind::Invalid(error)));
            }
        }
    }

    if let Some(id) = missing_hostility {
        problems.push(
            *Check::root(&crate::compiled_table_id(super::zone::HOSTILITY))
                .at("arena.hostility")
                .error(format!("missing row {id}")),
        );
    }
    for (name, key, table) in [
        ("clan_duties", "clans.chief_duty", duties.as_ref()),
        ("clan_duties", "clans.join_duty", duties.as_ref()),
        ("clan_tiers", "clans.create_tier", tiers.as_ref()),
    ] {
        if let Some(id) = profile.int(key).and_then(|id| u32::try_from(id).ok())
            && !table.map_or_else(
                || super::front::is_default_table_key(name, KeyRef::U32(id)),
                |table| table.find(KeyRef::U32(id)).is_some(),
            )
        {
            problems.push(
                *Check::root(&crate::compiled_table_id(name))
                    .at(key)
                    .error(format!("missing row {id}")),
            );
        }
    }

    if let (Some(quests), Some(steps)) = (quests, steps) {
        let first_steps: std::collections::BTreeSet<_> = steps
            .rows()
            .filter_map(|row| match (row.get("quest"), row.get("step")) {
                (Some(Value::UInt(quest)), Some(Value::UInt(1))) => Some(quest),
                _ => None,
            })
            .collect();
        for row in quests.rows() {
            if let KeyRef::U32(quest) = row.key()
                && !first_steps.contains(&u64::from(quest))
            {
                eprintln!("tables/quests.cstbl row {quest}: quest has no step 1");
            }
        }
    }

    let wars = war_zones(profile);
    for (name, table) in [("war_waves", waves), ("war_objectives", objectives)] {
        let Some(table) = table else { continue };
        let file = crate::compiled_table_id(name);
        for row in table.rows() {
            let at = Check::root(&file).at(row.key());
            if name == "war_waves"
                && let Some(Value::UInt(template)) = row.get("template")
                && let Ok(id) = u32::try_from(template)
                && !wave_templates
                    .as_ref()
                    .is_some_and(|table| table.get(id).is_some())
            {
                problems.push(*at.at("template").error(format!("unknown NPC template {id}")));
            }
            if let Some((column, reason)) = war_reference_error(row, &wars) {
                problems.push(*at.at(column).error(reason));
            }
        }
    }

    if let Some(table) = schedules {
        let event_ids: Vec<_> = table
            .rows()
            .filter_map(|row| match (row.get("action"), row.get("event")) {
                (Some(Value::Enum { name: "event", .. }), Some(Value::UInt(id))) => {
                    u32::try_from(id).ok().map(|id| (row.key(), id))
                }
                _ => None,
            })
            .collect();
        if !event_ids.is_empty() {
            let global = source
                .read(events::GLOBAL_ID, events::MAX_BYTES)
                .map_err(|error| error.to_string())
                .and_then(|bytes| EventSet::from_slice(&bytes).map_err(|error| error.to_string()));
            let file = crate::compiled_table_id("schedules");
            match global {
                Ok(global) => {
                    for (row, id) in event_ids {
                        if let Err(error) = global.check_world_event(id) {
                            problems.push(*Check::root(&file).at(row).at("event").error(error.to_string()));
                        }
                    }
                }
                Err(error) => problems.push(*Check::root(&file).at("event").error(error)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_c6_tables_are_registered_with_roles_and_limits() {
        let tables = crate::engine::engine_tables().unwrap();
        for entry in TABLES {
            assert!(tables.get(entry.name).is_some(), "{}", entry.name);
            assert_eq!(super::super::npcs::table_role(entry.name), Some(entry.role));
        }
        assert_eq!(TABLES.len(), 13);
    }

    #[test]
    fn quest_steps_round_trip_records_and_compound_key() {
        use cs_formats::table::{EXTENDED_FORMAT_VERSION, KeyRef, Lookup, source};

        let tables = crate::engine::engine_tables().unwrap();
        let schema = tables.get("quest_steps").unwrap();
        let file = "tables/quest_steps.toml";
        let input = b"[[row]]
quest=1
step=1
variant=0
needs=[{kind='money',count=10}]
rewards=[{kind='experience',count=-2}]";
        let lookup = |_: &str, _: KeyRef<'_>| Lookup::Found;
        let compiled =
            source::compile_with_schema(schema, file, input, &lookup, &Default::default()).unwrap();
        let table = Table::from_bytes_expecting(&compiled.bytes, schema).unwrap();
        assert_eq!(table.format_version(), EXTENDED_FORMAT_VERSION);
        let row = table.row(0).unwrap();
        assert_eq!(row.key().to_string(), "(1, 1, 0)");
        let Some(Value::List(needs)) = row.get("needs") else {
            unreachable!()
        };
        let fields: Vec<_> = needs.first().unwrap().record_fields().unwrap().collect();
        assert!(fields.contains(&("consume", &Value::Bool(true))));
    }
}
