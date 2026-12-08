//! MCS-051, IXC-022 and IXS-010 table declarations.

use cs_formats::table::{RowRef, Schema, Table, Value};
use cs_pack_core::Role;

use crate::{DeclareError, EngineTables, Problem, ProblemKind};

pub const MALL_OFFERS: &str = "mall_offers";
pub const PREVIEW_ITEMS: &str = "preview_items";
pub const FORTUNES: &str = "fortunes";
pub const FORTUNE_WEIGHTS: &str = "fortune_weights";
pub const FORTUNE_CARDS: &str = "fortune_cards";

const TABLES: &[(&str, &str, Role, usize)] = &[
    (
        MALL_OFFERS,
        include_str!("merchant_tables/mall_offers.toml"),
        Role::Server,
        1024,
    ),
    (
        PREVIEW_ITEMS,
        include_str!("merchant_tables/preview_items.toml"),
        Role::Client,
        4096,
    ),
    (
        FORTUNES,
        include_str!("merchant_tables/fortunes.toml"),
        Role::Both,
        1024,
    ),
    (
        FORTUNE_WEIGHTS,
        include_str!("merchant_tables/fortune_weights.toml"),
        Role::Server,
        1024,
    ),
    (
        FORTUNE_CARDS,
        include_str!("merchant_tables/fortune_cards.toml"),
        Role::Client,
        256,
    ),
];

/// Registers MCS-051, IXC-022, and IXS-010 tables.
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

pub(crate) fn validate(name: &str, table: &Table) -> Result<(), Box<Problem>> {
    if let Some(&(_, _, _, max)) = TABLES.iter().find(|entry| entry.0 == name)
        && table.row(max).is_some()
    {
        return Err(Box::new(Problem::file(
            &crate::compiled_table_id(name),
            ProblemKind::Invalid(format!("{name}: at most {max} rows")),
        )));
    }
    Ok(())
}

/// Validate references whose source and target have different key representations, and offer stack limits.
/// Return outer None from the lookup when the target is supplied by another package.
pub fn validate_references<'a>(
    file: &str,
    name: &str,
    table: &Table,
    mut lookup: impl FnMut(&str, u32) -> Option<Option<RowRef<'a>>>,
) -> Result<(), Box<Problem>> {
    use super::{companion_tables::ITEM_STATES, items::ITEMS};
    let (column, target) = match name {
        FORTUNES => ("card", FORTUNE_CARDS),
        MALL_OFFERS => ("item", ITEMS),
        _ => return Ok(()),
    };
    for row in table.rows() {
        let bad = |column, message| {
            Box::new(Problem::key(
                file,
                &format!("table {name}, row key {}, column {column}", row.key()),
                ProblemKind::Invalid(message),
            ))
        };
        if name == MALL_OFFERS
            && let Some(Value::UInt(state)) = row.get("state")
            && state != 0
            && matches!(lookup(ITEM_STATES, state as u32), Some(None))
        {
            return Err(bad("state", format!("missing key {state} in {ITEM_STATES}")));
        }
        let Some(Value::UInt(id)) = row.get(column) else {
            continue;
        };
        let Some(reference) = lookup(target, id as u32) else {
            continue;
        };
        let Some(reference) = reference else {
            if name == MALL_OFFERS {
                // MCS-051 handles unresolved offer items while loading the mall's offer list.
                continue;
            }
            return Err(bad(column, format!("missing key {id} in {target}")));
        };
        if name == MALL_OFFERS
            && let (Some(Value::UInt(count)), Some(Value::UInt(stack_max))) =
                (row.get("count"), reference.get("stack_max"))
            && count > stack_max.saturating_mul(64)
        {
            return Err(bad("count", "exceeds the item's stack maximum times 64".into()));
        }
    }
    Ok(())
}
