//! Shared inventory, item instance, currency, item service, NPC menu, and form choice tables.

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::{
    layout::registry::WindowRegistry,
    table::{KeyRef, RowRef, Schema, Table, Value},
};

use crate::{DeclareError, EffectiveTables, EngineTables, Problem, ProblemKind, Profile, ProfileSource};

use super::{item_server::SHOPS, items::EQUIPMENT_SLOTS, items_ui::conditions::item_parser, server::STATS};

pub const COMPANION_KINDS: &str = "companion_kinds";

pub const INVENTORY_AREAS: &str = "inventory_areas";
pub const ITEM_PROPS: &str = "item_props";
pub const ITEM_STATES: &str = "item_states";
pub const CURRENCIES: &str = "currencies";
pub const ITEM_SERVICES: &str = "item_services";
pub const NPC_MENUS: &str = "npc_menus";
pub const FORM_CHOICES: &str = "form_choices";

const SCHEMAS: &[(&str, &str, usize)] = &[
    (
        COMPANION_KINDS,
        include_str!("companion_tables/companion_kinds.toml"),
        4096,
    ),
    (
        INVENTORY_AREAS,
        include_str!("companion_tables/inventory_areas.toml"),
        16,
    ),
    (ITEM_PROPS, include_str!("companion_tables/item_props.toml"), 64),
    (
        ITEM_STATES,
        include_str!("companion_tables/item_states.toml"),
        255,
    ),
    (CURRENCIES, include_str!("companion_tables/currencies.toml"), 16),
    (
        ITEM_SERVICES,
        include_str!("companion_tables/item_services.toml"),
        256,
    ),
    (NPC_MENUS, include_str!("companion_tables/npc_menus.toml"), 4096),
    (
        FORM_CHOICES,
        include_str!("companion_tables/form_choices.toml"),
        4096,
    ),
];

pub fn contains(name: &str) -> bool {
    SCHEMAS.iter().any(|(table, _, _)| *table == name)
}

pub(super) fn register_tables(tables: &mut EngineTables) -> Result<(), DeclareError> {
    for &(name, schema, _) in SCHEMAS {
        let schema = Schema::from_toml(schema).map_err(|error| DeclareError::Schema {
            table: name.into(),
            error,
        })?;
        tables.declare(name, schema)?;
    }
    Ok(())
}

/// Check invariants and conditions that the column schema cannot express.
pub fn validate(
    tables: &EffectiveTables,
    file: &str,
    name: &str,
    table: &Table,
    windows: &WindowRegistry,
    mut lookup: impl FnMut(&str, KeyRef<'_>) -> Option<bool>,
) -> Result<(), Box<Problem>> {
    let Some(&(_, _, max)) = SCHEMAS.iter().find(|(table, _, _)| *table == name) else {
        return Ok(());
    };
    let bad = |row: &RowRef<'_>, column: &str, message: String| {
        Box::new(Problem::key(
            file,
            &format!("table {name}, row key {}, column {column}", row.key()),
            ProblemKind::Invalid(message),
        ))
    };
    let parse_item = item_parser(tables);
    let mut worn = false;
    let mut storage = false;
    let mut unique_keys = BTreeSet::new();
    for row in table.rows() {
        let invalid = |column, message: &str| bad(&row, column, message.into());
        if row.index() >= max {
            return Err(bad(&row, "id", format!("table exceeds the limit of {max} rows")));
        }
        if let Some(Value::Str(window)) = row.get("window")
            && (window.trim().is_empty() || (!windows.is_empty() && !windows.contains_key(window)))
        {
            return Err(bad(&row, "window", format!("unknown window {window:?}")));
        }
        match name {
            INVENTORY_AREAS => {
                match enum_value(row.get("kind")) {
                    Some("worn") if std::mem::replace(&mut worn, true) => {
                        return Err(invalid("kind", "only one worn area is allowed"));
                    }
                    Some("storage") if std::mem::replace(&mut storage, true) => {
                        return Err(invalid("kind", "only one storage area is allowed"));
                    }
                    _ => {}
                }
                if let Err((column, message)) = area(tables, table, &row, &mut lookup) {
                    return Err(invalid(column, message));
                }
            }
            COMPANION_KINDS | ITEM_STATES => {
                // The source compiler checks unique sets. Precompiled inputs need the same check.
                if let Some(Value::Str(key)) = row.get("key")
                    && !unique_keys.insert(key)
                {
                    return Err(bad(&row, "key", format!("duplicate key {key:?}")));
                }
            }
            ITEM_SERVICES => {
                if let Err((column, message)) = service(&row) {
                    return Err(bad(&row, &column, message.into()));
                }
                if let Some(Value::UInt(state)) = row.get("unseal_state")
                    && let Ok(state) = u32::try_from(state)
                    && lookup(ITEM_STATES, KeyRef::U32(state)) == Some(false)
                {
                    return Err(bad(
                        &row,
                        "unseal_state",
                        format!("missing key {state} in {ITEM_STATES}"),
                    ));
                }
            }
            CURRENCIES => {
                // ISV-023 stores a u16 stat ID, while the stats table key is stored as u32.
                if let Some(Value::UInt(stat)) = row.get("stat")
                    && let Ok(stat) = u32::try_from(stat)
                    && lookup(STATS, KeyRef::U32(stat)) == Some(false)
                {
                    return Err(bad(&row, "stat", format!("missing key {stat} in {STATS}")));
                }
            }
            NPC_MENUS => {
                if let Err((column, message)) = menu(table, &row, &mut lookup) {
                    return Err(bad(&row, &column, message));
                }
            }
            _ => {}
        }
        if name == COMPANION_KINDS {
            let familiar = enum_value(row.get("role")) == Some("familiar");
            if let Err((column, message)) = summon_stance(&row) {
                return Err(invalid(column, message));
            }
            if familiar && !matches!(row.get("item"), Some(Value::UInt(_))) {
                return Err(invalid("item", "a familiar kind needs a familiar item"));
            }
        }
        for (column, text) in conditions(name, &row) {
            parse_item(text).map_err(|error| bad(&row, &column, error.to_string()))?;
        }
    }
    if name == INVENTORY_AREAS && !worn {
        let message = "inventory_areas must contain exactly one worn area";
        return Err(table.rows().next().map_or_else(
            || Box::new(Problem::key(file, "kind", ProblemKind::Invalid(message.into()))),
            |row| bad(&row, "kind", message.into()),
        ));
    }
    Ok(())
}

/// Resolves the initial stance of an FMS-001 companion kind row.
pub fn summon_stance<'a>(row: &RowRef<'a>) -> Result<&'a str, (&'static str, &'static str)> {
    let role_stances: &[&str] = if enum_value(row.get("role")) == Some("familiar") {
        &["assist", "protect", "loot"]
    } else {
        &["hide", "guard", "hold", "watch", "formation", "rest"]
    };
    let accepted = if let Some(Value::List(stances)) = row.get("stances") {
        stances
            .into_iter()
            .map(|value| {
                enum_value(Some(value))
                    .filter(|name| role_stances.contains(name))
                    .ok_or(("stances", "stance does not belong to the companion role"))
            })
            .collect::<Result<Vec<_>, _>>()?
    } else {
        role_stances.to_vec()
    };
    let Some(&first) = accepted.first() else {
        return Err(("stances", "at least one stance is required"));
    };
    let initial = enum_value(row.get("stance")).unwrap_or(first);
    if !accepted.contains(&initial) {
        return Err(("stance", "summon stance must be accepted by the kind"));
    }
    Ok(initial)
}

fn enum_value(value: Option<Value<'_>>) -> Option<&str> {
    match value {
        Some(Value::Enum { name, .. }) => Some(name),
        _ => None,
    }
}

fn list<'a>(row: &RowRef<'a>, column: &str) -> Vec<Value<'a>> {
    match row.get(column) {
        Some(Value::List(values)) => values,
        _ => Vec::new(),
    }
}

fn area(
    tables: &EffectiveTables,
    table: &Table,
    row: &RowRef<'_>,
    lookup: &mut impl FnMut(&str, KeyRef<'_>) -> Option<bool>,
) -> Result<(), (&'static str, &'static str)> {
    if let Some(Value::Str(key)) = row.get("key")
        && (key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'))
    {
        return Err(("key", "expected a nonempty key using a-z, 0-9 or _"));
    }
    if matches!((row.get("size"), row.get("pages")),
        (Some(Value::UInt(size)), Some(Value::UInt(pages))) if !size.is_multiple_of(pages))
    {
        return Err(("pages", "size must be divisible by pages"));
    }
    if let Some(Value::Str(column)) = row.get("distinct")
        && ![super::items::ITEMS, super::items::ITEM_VARIANTS]
            .iter()
            .any(|name| {
                tables
                    .schema(name)
                    .is_some_and(|schema| schema.column(column).is_some())
            })
    {
        return Err(("distinct", "expected a combined item column"));
    }
    let Some(record) = row.get("enabled_by") else {
        return Ok(());
    };
    if record == Value::Null {
        return Ok(());
    }
    let field = |key| fields_for(&record, key);
    if enum_value(row.get("kind")) != Some("extra") {
        return Err(("enabled_by", "only an extra area can have an enabling place"));
    }
    let (Some(Value::UInt(id)), Some(Value::UInt(index))) = (field("area"), field("index")) else {
        return Ok(());
    };
    let Some(target) = u32::try_from(id).ok().and_then(|id| table.get(id)) else {
        return Err(("enabled_by.area", "missing inventory area"));
    };
    if target.key() == row.key() || !matches!(enum_value(target.get("kind")), Some("worn" | "bag" | "extra"))
    {
        return Err(("enabled_by.area", "expected another carried area"));
    }
    let index = u32::try_from(index).unwrap_or(u32::MAX);
    let outside = if enum_value(target.get("kind")) == Some("worn") {
        lookup(EQUIPMENT_SLOTS, KeyRef::U32(index)) == Some(false)
    } else {
        matches!(target.get("size"), Some(Value::UInt(size)) if u64::from(index) >= size)
    };
    if outside {
        return Err(("enabled_by.index", "missing place in the enabling area"));
    }
    Ok(())
}

fn service(row: &RowRef<'_>) -> Result<(), (String, &'static str)> {
    let mut roles = BTreeSet::new();
    for (i, record) in list(row, "inputs").iter().enumerate() {
        let field = |key| fields_for(record, key);
        if let Some(Value::UInt(role)) = field("role")
            && !roles.insert(role)
        {
            return Err((format!("inputs[{i}].role"), "duplicate input role"));
        }
        if matches!(
            (field("required"), field("slots")),
            (Some(Value::UInt(required)), Some(Value::UInt(slots))) if required > slots
        ) {
            return Err((format!("inputs[{i}].required"), "must not exceed slots"));
        }
        if field("one_per_place") == Some(Value::Bool(false)) && field("count") == Some(Value::UInt(0)) {
            return Err((
                format!("inputs[{i}].count"),
                "a counted input needs a positive count",
            ));
        }
        if matches!(field("same_divisor"), Some(Value::UInt(_)))
            && field("same_modulus") == Some(Value::UInt(0))
        {
            return Err((
                format!("inputs[{i}].same_modulus"),
                "an active same test needs a positive modulus",
            ));
        }
    }
    let mut ids = BTreeSet::new();
    for (i, record) in list(row, "outcomes").iter().enumerate() {
        if let Some(Value::UInt(id)) = fields_for(record, "id")
            && !ids.insert(id)
        {
            return Err((format!("outcomes[{i}].id"), "duplicate outcome ID"));
        }
    }
    Ok(())
}

fn menu(
    menus: &Table,
    row: &RowRef<'_>,
    lookup: &mut impl FnMut(&str, KeyRef<'_>) -> Option<bool>,
) -> Result<(), (String, String)> {
    for (i, record) in list(row, "choices").iter().enumerate() {
        let action = enum_value(fields_for(record, "action"));
        let Some(Value::UInt(arg)) = fields_for(record, "arg") else {
            continue;
        };
        let Ok(id) = u32::try_from(arg) else { continue };
        let target = match action {
            Some("shop") if id != 0 => SHOPS,
            Some("service") if id != 0 => ITEM_SERVICES,
            Some("menu") => NPC_MENUS,
            Some("sale_board") if id > 1 => {
                return Err((format!("choices[{i}].arg"), "expected sale board 0 or 1".into()));
            }
            _ => continue,
        };
        if matches!(target, NPC_MENUS | ITEM_SERVICES) && id > u32::from(u16::MAX) {
            return Err((format!("choices[{i}].arg"), format!("{target} ID exceeds u16")));
        }
        let exists = if target == NPC_MENUS {
            if row.key() == KeyRef::U32(id) {
                return Err((format!("choices[{i}].arg"), "expected another menu".into()));
            }
            Some(menus.get(id).is_some())
        } else {
            lookup(target, KeyRef::U32(id))
        };
        if exists == Some(false) {
            return Err((
                format!("choices[{i}].arg"),
                format!("missing key {id} in table {target}"),
            ));
        }
    }
    Ok(())
}

fn fields_for<'a>(record: &Value<'a>, field: &str) -> Option<Value<'a>> {
    record
        .record_fields()?
        .find_map(|(name, value)| (name == field).then(|| value.clone()))
}

pub(super) fn conditions<'a>(name: &str, row: &RowRef<'a>) -> Vec<(String, &'a str)> {
    let mut result = Vec::new();
    if name == INVENTORY_AREAS {
        if let Some(Value::Str(text)) = row.get("accept") {
            result.push(("accept".into(), text));
        }
        for (i, value) in list(row, "place_accept").into_iter().enumerate() {
            if let Value::Str(text) = value {
                result.push((format!("place_accept[{i}]"), text));
            }
        }
    } else if name == ITEM_SERVICES {
        for (i, record) in list(row, "inputs").iter().enumerate() {
            for field in ["accept", "limit_when"] {
                if let Some(Value::Str(text)) = fields_for(record, field) {
                    result.push((format!("inputs[{i}].{field}"), text));
                }
            }
        }
    }
    result
}

pub(crate) fn validate_compiled(profile: &Profile, source: &dyn ProfileSource, problems: &mut Vec<Problem>) {
    if !source.is_complete() {
        return;
    }
    let tables = profile.tables();
    let mut open = |name| match tables.open_from(source, name) {
        Ok(table) => Some(table),
        Err(
            crate::TableOpenError::UnknownTable(_)
            | crate::TableOpenError::Source {
                error: crate::SourceError::NotFound(_),
                ..
            },
        ) => None,
        Err(crate::TableOpenError::InvalidRow(problem)) => {
            problems.push(*problem);
            None
        }
        Err(error) => {
            problems.push(Problem::file(
                &crate::compiled_table_id(name),
                ProblemKind::Invalid(error.to_string()),
            ));
            None
        }
    };
    let windows = &profile.front_data().windows;
    let mut targets = BTreeMap::new();
    let mut row_problems = Vec::new();
    let kinds = open(COMPANION_KINDS);
    for &(name, _, _) in SCHEMAS {
        if name == COMPANION_KINDS {
            continue; // Row validation already ran when opening the table.
        }
        let Some(table) = open(name) else { continue };
        let lookup = |target: &str, key: KeyRef<'_>| {
            let table = match target {
                ITEM_SERVICES => targets
                    .entry(ITEM_SERVICES)
                    .or_insert_with(|| open(ITEM_SERVICES)),
                SHOPS => targets.entry(SHOPS).or_insert_with(|| open(SHOPS)),
                EQUIPMENT_SLOTS => targets
                    .entry(EQUIPMENT_SLOTS)
                    .or_insert_with(|| open(EQUIPMENT_SLOTS)),
                ITEM_STATES => targets.entry(ITEM_STATES).or_insert_with(|| open(ITEM_STATES)),
                STATS if source.is_excluded(&crate::compiled_table_id(STATS)) => return None,
                STATS => targets.entry(STATS).or_insert_with(|| open(STATS)),
                _ => return None,
            };
            table
                .as_ref()
                .map(|table| table.find(key).is_some())
                .or(match target {
                    ITEM_SERVICES | ITEM_STATES | STATS => Some(false),
                    EQUIPMENT_SLOTS => Some(matches!(key, KeyRef::U32(0 | 1))),
                    _ => None,
                })
        };
        if let Err(error) = validate(
            tables,
            &crate::compiled_table_id(name),
            name,
            &table,
            windows,
            lookup,
        ) {
            row_problems.push(*error);
        }
        if matches!(name, ITEM_SERVICES | ITEM_STATES) {
            targets.insert(name, Some(table));
        }
    }
    // Leave incompatible item and skill tables to their consumers unless a companion kind needs
    // the item table. Rows that do open still need their companion references checked.
    let needs_items = kinds.as_ref().is_some_and(|table| {
        table
            .rows()
            .any(|row| matches!(row.get("item"), Some(Value::UInt(_))))
    });
    let items = if needs_items {
        open(super::items::ITEMS)
    } else {
        tables.open_from(source, super::items::ITEMS).ok()
    };
    let templates = kinds.as_ref().and_then(|_| open(super::npcs::NPC_TEMPLATES));
    let effects = tables.open_from(source, super::skill_server::SKILL_EFFECTS).ok();
    for (name, table) in [
        (COMPANION_KINDS, kinds.as_ref()),
        (super::items::ITEMS, items.as_ref()),
        (super::skill_server::SKILL_EFFECTS, effects.as_ref()),
    ] {
        let Some(table) = table else { continue };
        let lookup = |target: &str, id| {
            if source.is_excluded(&crate::compiled_table_id(target)) {
                return None;
            }
            let target = match target {
                COMPANION_KINDS => &kinds,
                super::items::ITEMS => &items,
                super::npcs::NPC_TEMPLATES => &templates,
                _ => return None,
            };
            Some(target.as_ref().and_then(|table| table.get(id)))
        };
        if let Err(error) = validate_kind_references(&crate::compiled_table_id(name), name, table, lookup) {
            row_problems.push(*error);
        }
    }
    problems.extend(row_problems);
}

/// Validate role-specific companion references using the available target rows.
/// The lookup returns outer None for targets supplied by a different package or role.
pub fn validate_kind_references<'a>(
    file: &str,
    name: &str,
    table: &Table,
    mut lookup: impl FnMut(&str, u32) -> Option<Option<RowRef<'a>>>,
) -> Result<(), Box<Problem>> {
    use super::{items::ITEMS, npcs::NPC_TEMPLATES, skill_server::SKILL_EFFECTS};

    if !matches!(name, COMPANION_KINDS | SKILL_EFFECTS | ITEMS) {
        return Ok(());
    }
    for row in table.rows() {
        let (column, target) = match name {
            COMPANION_KINDS => ("item", ITEMS),
            SKILL_EFFECTS if enum_value(row.get("kind")) == Some("summon") => ("companion", COMPANION_KINDS),
            ITEMS => ("familiar_kind", COMPANION_KINDS),
            _ => continue,
        };
        let bad = |column, message: String| {
            Box::new(Problem::key(
                file,
                &format!("table {name}, row key {}, column {column}", row.key()),
                ProblemKind::Invalid(message),
            ))
        };
        if name == COMPANION_KINDS
            && let Some(Value::UInt(template)) = row.get("template")
            && let Ok(template) = u32::try_from(template)
            && matches!(lookup(NPC_TEMPLATES, template), Some(None))
        {
            return Err(bad(
                "template",
                format!("missing key {template} in {NPC_TEMPLATES}"),
            ));
        }
        let Some(Value::UInt(id)) = row.get(column) else {
            if name == SKILL_EFFECTS {
                return Err(bad(column, "summon requires a guard kind".into()));
            }
            continue;
        };
        let Some(result) = u32::try_from(id).ok().and_then(|id| lookup(target, id)) else {
            continue;
        };
        let Some(referenced) = result else {
            return Err(bad(column, format!("missing key {id} in {target}")));
        };
        match name {
            SKILL_EFFECTS if enum_value(referenced.get("role")) != Some("guard") => {
                return Err(bad(column, "summon must reference a guard kind".into()));
            }
            COMPANION_KINDS
                if enum_value(row.get("role")) == Some("familiar")
                    && (enum_value(referenced.get("familiar")) != Some("familiar")
                        || !matches!(row.key(), KeyRef::U32(kind) if referenced.get("familiar_kind") == Some(Value::UInt(kind.into())))) =>
            {
                return Err(bad(
                    column,
                    "item must be a familiar referring back to this kind".into(),
                ));
            }
            _ => {}
        }
    }
    Ok(())
}
