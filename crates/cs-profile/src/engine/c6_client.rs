//! Client presentation tables for quests, helpers, war and boards.

use std::collections::BTreeSet;

use cs_formats::table::{RowRef, Schema, Table, Value, ids};
use cs_pack_core::Role;

use crate::{DeclareError, EngineTables, ProfileSchema, RegisterError};

use super::front::{Check, Checked, valid_control_path};

pub(crate) mod profile;

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    profile::register(schema)
}

macro_rules! table {
    ($name:literal, $role:ident, $max:literal) => {
        (
            $name,
            include_str!(concat!("c6_client/", $name, ".toml")),
            Role::$role,
            $max,
        )
    };
}

const TABLES: &[(&str, &str, Role, usize)] = &[
    table!("object_motions", Client, 1024),
    table!("portraits", Client, 65_535),
    table!("helper_messages", Client, 4096),
    table!("helper_keywords", Client, 4096),
    table!("board_sections", Both, 8),
    table!("help_pages", Client, 1024),
    table!("world_map_pages", Client, 64),
    table!("world_map_finds", Client, 8192),
    table!("tips", Client, 4096),
    table!("story_scenes", Client, 256),
    table!("timer_kinds", Client, 65_536),
    table!("quest_headings", Client, 65_536),
    table!("quest_locations", Client, 65_535),
    table!("quest_maps", Client, 65_536),
    // HUD-052A (Q-2433)
    table!("target_frames", Client, 65_536),
    // NQP-032A (Q-2488)
    table!("warp_looks", Client, 1024),
];

pub fn register_tables(tables: &mut EngineTables) -> Result<(), DeclareError> {
    for &(name, definition, _, _) in TABLES {
        let schema = Schema::from_toml(definition).map_err(|error| DeclareError::Schema {
            table: name.into(),
            error,
        })?;
        tables.declare(name, schema)?;
    }
    Ok(())
}

pub(super) fn table_role(name: &str) -> Option<Role> {
    TABLES.iter().find(|entry| entry.0 == name).map(|entry| entry.2)
}

pub(crate) fn validate(file: &str, name: &str, table: &Table) -> Checked {
    let Some(&(_, _, _, max)) = TABLES.iter().find(|entry| entry.0 == name) else {
        return Ok(());
    };
    let root = Check::root(file);
    root.at(name)
        .require(table.row(max).is_none(), &format!("at most {max} rows"))?;
    let mut overview = 0;
    for row in table.rows() {
        let at = root.at(name).at(row.key());
        match name {
            "object_motions" => check_motion(&at, &row)?,
            "helper_messages" => {
                for column in ["levels", "pet_levels"] {
                    check_range(&at, &row, column, false)?;
                }
                if let Some(Value::List(answers)) = row.get("answers") {
                    for (index, answer) in answers.iter().enumerate() {
                        if let Some(Value::UInt(id)) = field(answer, "next") {
                            at.at("answers").at(index).at("next").require(
                                *id == 0 || table.get(*id as u32).is_some(),
                                "unknown helper message",
                            )?;
                        }
                    }
                }
            }
            "world_map_pages" => {
                for column in ["group", "area"] {
                    if let Some(Value::Str(path)) = row.get(column) {
                        at.at(column).require(
                            !path.is_empty() && valid_control_path(path),
                            "invalid control path",
                        )?;
                    }
                }
                if matches!(row.get("kind"), Some(Value::Enum { name: "world", .. })) {
                    overview += 1;
                } else {
                    for column in ["area", "world"] {
                        at.at(column).require(
                            !matches!(row.get(column), Some(Value::Null)),
                            "required for a zone or close-up",
                        )?;
                    }
                }
            }
            "world_map_finds" => at.at("page").require(
                matches!(row.get("page"), Some(Value::UInt(page)) if u16::try_from(page).is_ok()),
                "page ID exceeds u16",
            )?,
            "tips" => {
                for column in ["levels", "experience"] {
                    check_range(&at, &row, column, false)?;
                }
            }
            "story_scenes" => {
                if let Some(Value::List(captions)) = row.get("captions") {
                    for (index, caption) in captions.iter().enumerate() {
                        at.at("captions").at(index).at("end").require(
                            matches!((field(caption, "start"), field(caption, "end")),
                                (Some(Value::F32(start)), Some(Value::F32(end))) if end > start),
                            "caption must end after its start",
                        )?;
                    }
                }
            }
            "timer_kinds" => check_range(&at, &row, "range", true)?,
            // NQP-032A (Q-2488): the key is the string ID of a warp's name.
            "warp_looks" => at.at("name").require(
                matches!(row.get("name"), Some(Value::Str(name)) if ids::is_valid_string_id(name)),
                "invalid string ID",
            )?,
            _ => {}
        }
    }
    root.at(name).require(
        name != "world_map_pages" || overview == 1,
        "expected exactly one world overview",
    )
}

/// NQP-013 (Q-1744): a row whose `rate` is not finite and positive, or that lists one part twice, is invalid and
/// rejected at load.
fn check_motion(at: &Check<'_>, row: &RowRef<'_>) -> Checked {
    at.at("rate").require(
        matches!(row.get("rate"), Some(Value::F32(value)) if value.is_finite() && value > 0.0),
        "motion rate must be finite and positive",
    )?;
    let Some(Value::List(targets)) = row.get("parts") else {
        return Ok(());
    };
    let mut parts = BTreeSet::new();
    for (index, target) in targets.iter().enumerate() {
        if let Some(Value::UInt(part)) = field(target, "part") {
            at.at("parts")
                .at(index)
                .at("part")
                .require(parts.insert(*part), "part listed more than once in the row")?;
        }
    }
    Ok(())
}

fn field<'a, 'b>(value: &'b Value<'a>, name: &str) -> Option<&'b Value<'a>> {
    value
        .record_fields()?
        .find_map(|(key, value)| (key == name).then_some(value))
}

fn check_range(at: &Check<'_>, row: &RowRef<'_>, column: &str, exclusive: bool) -> Checked {
    let Some(Value::List(bounds)) = row.get(column) else {
        return Ok(());
    };
    let ordered = match bounds.as_slice() {
        [Value::UInt(min), Value::UInt(max)] => min <= max,
        [Value::Int(min), Value::Int(max)] if exclusive => min < max,
        _ => false,
    };
    at.at(column).require(ordered, "invalid range bounds")
}
