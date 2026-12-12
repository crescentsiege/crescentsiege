//! Item server tables and values (SVD-005, ISV-061, ISV-082, ISV-100, ISV-102, ISV-150).

use cs_formats::table::{
    ColumnDef as Column, ColumnType, IntType, KeyRef, KeyType, ScalarType, Schema, Table, Value,
};

use crate::{DeclareError, EngineTables, Entry, ProfileSchema, ProfileValue, RegisterError, ValueType};

use super::items::{ITEMS, MISSING_VARIANT, VARIANT_DIVISOR, resolve_rows};

mod condition;

pub const SHOPS: &str = "shops";
pub const SHOP_ITEMS: &str = "shop_items";
pub const DROP_TABLES: &str = "drop_tables";
pub const DROP_ENTRIES: &str = "drop_entries";
pub const PRODUCTION: &str = "production";
pub const SERVICE_RECIPES: &str = "service_recipes";
pub const TABLES: &[&str] = &[
    SHOPS,
    SHOP_ITEMS,
    DROP_TABLES,
    DROP_ENTRIES,
    PRODUCTION,
    SERVICE_RECIPES,
];

pub(crate) const EXACT_INTEGER_MAX: i64 = (1 << 53) - 1;

pub(crate) fn value_in_items_file(name: &str) -> bool {
    matches!(
        name,
        "ground.bundle_max"
            | "ground.drop_owner_time"
            | "ground.lifetime"
            | "ground.look"
            | "ground.max_bundles"
            | "ground.model"
            | "ground.model_offset"
            | "ground.model_scale"
            | "ground.open_range"
            | "ground.owner_time"
            | "ground.party_mode"
            | "ground.party_range"
            | "ground.party_range_from"
            | "ground.party_sees"
            | "ground.player_drop"
            | "ground.with_corpse"
            | "inventory.capacity"
            | "inventory.duplicate_state"
            | "inventory.merge_on_move"
            | "inventory.money_max"
            | "npc.window_range"
            | "repair.cannot_when"
            | "repair.divisor"
            | "shop.sell_divisor"
            | "stats.points_stat"
            | "stats.raisable"
            | "storage.open_fee"
            | "storage.scope"
            | "trade.answer_timeout"
            | "trade.ask_interval"
            | "trade.change_clears_decision"
            | "trade.cross_nation"
            | "trade.max_items"
            | "trade.range"
    )
}

pub(crate) fn canonical_key(name: &str) -> &str {
    match name {
        "items.ground.look" => "ground.look",
        "items.ground.model" => "ground.model",
        "items.ground.model_scale" => "ground.model_scale",
        "items.ground.model_offset" => "ground.model_offset",
        _ => name,
    }
}

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    use ValueType as T;
    let u32_type = || T::int(0, i64::from(u32::MAX));
    let u8_type = || T::int(0, i64::from(u8::MAX));
    let empty = || ProfileValue::List(Vec::new());
    for entry in [
        Entry::constant(
            "inventory.capacity",
            u32_type(),
            u32::MAX,
            "Carried weight capacity.",
        ),
        Entry::constant(
            "inventory.money_max",
            T::int(1, EXACT_INTEGER_MAX),
            1_000_000_000_000i64,
            "Maximum carried money.",
        ),
        Entry::switch(
            "inventory.merge_on_move",
            T::Bool,
            true,
            "Merge compatible stacks on move.",
        ),
        Entry::constant(
            "inventory.duplicate_state",
            u8_type(),
            0,
            "State used to mark a duplicate serial.",
        ),
        Entry::constant(
            "items.durability_notify_step",
            T::int(1, 100),
            1,
            "Durability notification step in percent.",
        ),
        Entry::constant(
            "items.durability_look_bands",
            T::list(T::int(0, 100), 0, 4),
            empty(),
            "Durability appearance thresholds in percent.",
        ),
        Entry::constant(
            "items.log_days",
            T::int(1, 3650),
            90,
            "Retention for the server item log in days.",
        ),
        Entry::constant(
            "ground.bundle_max",
            T::int(1, 16),
            8,
            "Maximum entries in a ground bundle.",
        ),
        Entry::constant(
            "ground.lifetime",
            T::int(10, 86400),
            180,
            "Ground bundle lifetime in seconds.",
        ),
        Entry::constant(
            "ground.max_bundles",
            T::int(1, 20_000),
            1_000,
            "Ground bundles a zone holds; a new one beyond it expires the oldest (ISV-051, Q-1694).",
        ),
        Entry::switch(
            "ground.with_corpse",
            T::Bool,
            false,
            "Remove the bundle with its corpse.",
        ),
        Entry::constant(
            "ground.owner_time",
            u32_type(),
            60,
            "Loot ownership in seconds, or zero for the full lifetime.",
        ),
        Entry::switch(
            "ground.party_sees",
            T::Bool,
            true,
            "Show claimed loot to the owner's party.",
        ),
        Entry::constant(
            "ground.open_range",
            T::float(1.0, 100.0),
            6.0,
            "Loot opening range in metres.",
        ),
        Entry::switch(
            "ground.party_mode",
            T::enumeration(&["taker", "round_robin", "random"]),
            "taker",
            "Party loot distribution.",
        ),
        Entry::constant(
            "ground.party_range",
            T::float(0.0, 1000.0),
            50.0,
            "Party loot range in metres.",
        ),
        Entry::switch(
            "ground.party_range_from",
            T::enumeration(&["bundle", "taker"]),
            "bundle",
            "Measure the party loot range from the bundle or from the taker (ISV-053, Q-1440).",
        ),
        Entry::switch(
            "ground.player_drop",
            T::Bool,
            false,
            "Allow players to drop items.",
        ),
        Entry::constant(
            "ground.drop_owner_time",
            u32_type(),
            10,
            "Player drop ownership in seconds.",
        ),
        Entry::constant(
            "npc.window_range",
            T::float(1.0, 100.0),
            10.0,
            "NPC window range in metres.",
        ),
        Entry::constant(
            "shop.sell_divisor",
            T::int(1, 1000),
            4,
            "Divisor for the sell price.",
        ),
        Entry::constant(
            "repair.divisor",
            T::int(1, 1000),
            2,
            "Divisor for the repair price.",
        ),
        Entry::constant(
            "repair.cannot_when",
            T::string(condition::MAX_BYTES),
            "false",
            "Condition that prevents repair.",
        ),
        Entry::switch(
            "storage.scope",
            T::enumeration(&["account", "character"]),
            "account",
            "Owner of stored items and money.",
        ),
        Entry::constant(
            "storage.open_fee",
            T::int(0, EXACT_INTEGER_MAX),
            0,
            "Money charged when storage opens.",
        ),
        Entry::constant(
            "trade.range",
            T::float(1.0, 100.0),
            6.0,
            "Trade request range in metres.",
        ),
        Entry::switch(
            "trade.cross_nation",
            T::Bool,
            true,
            "Permit trade between nations.",
        ),
        Entry::constant(
            "trade.ask_interval",
            T::float(0.0, 60.0),
            3.0,
            "Minimum seconds between trade requests.",
        ),
        Entry::constant(
            "trade.answer_timeout",
            T::float(5.0, 300.0),
            30.0,
            "Seconds allowed to answer a trade request.",
        ),
        Entry::constant(
            "trade.max_items",
            T::int(1, 16),
            12,
            "Maximum item entries per trade offer.",
        ),
        Entry::switch(
            "trade.change_clears_decision",
            T::Bool,
            true,
            "Clear trade decisions when an offer changes.",
        ),
        Entry::constant(
            "stats.raisable",
            T::list(T::Symbol { max_len: 32 }, 0, 16),
            empty(),
            "Stat keys players may raise.",
        ),
        Entry::constant(
            "stats.points_stat",
            T::Optional(Box::new(T::Symbol { max_len: 32 })),
            ProfileValue::Unset,
            "Stat that pays for raising stats.",
        ),
    ] {
        schema.register(entry)?;
    }
    Ok(())
}

fn int(name: &str, ty: IntType) -> Column {
    Column::scalar(name, ScalarType::int(ty))
}

fn range(name: &str, ty: IntType, min: i128, max: i128) -> Column {
    Column::scalar(
        name,
        ScalarType::Int {
            ty,
            min: Some(min),
            max: Some(max),
        },
    )
}

fn enumeration(name: &str, values: &[&str]) -> Column {
    Column::scalar(name, ScalarType::enumeration(values))
}

fn reference(name: &str, table: &str) -> Column {
    Column::scalar(name, ScalarType::reference(table, KeyType::U32))
}

fn list(name: &str, item: ScalarType, max_items: u32) -> Column {
    Column::new(name, ColumnType::List { item, max_items })
}

fn outcome(name: &str) -> Column {
    use IntType::{I32, U8, U32};
    Column::scalar(
        name,
        ScalarType::Record(vec![
            int("outcome", U8),
            enumeration("target", &["keep", "remove", "change"]),
            int("change_to", U32).nullable(),
            int("change_delta", I32).with_default(0),
            int("set_state", U8).nullable(),
            Column::scalar("full_durability", ScalarType::Bool).with_default(true),
            list(
                "consume",
                ScalarType::Int {
                    ty: U8,
                    min: Some(0),
                    max: Some(15),
                },
                16,
            ),
            reference("grant_table", DROP_TABLES).nullable(),
            enumeration("familiar", &["none", "hatch", "rename", "transform"]).with_default("none"),
        ]),
    )
}

pub fn register_tables(tables: &mut EngineTables) -> Result<(), DeclareError> {
    use IntType::{U8, U16, U32, U64};
    let chance = || range("chance", U32, 0, 1_000_000);
    for (name, key, columns) in [
        (
            SHOPS,
            &[] as &[&str],
            vec![
                int("id", U32).key(),
                int("currency", U8).with_default(0),
                Column::scalar("buys", ScalarType::Bool).with_default(true),
                range("pages", U8, 1, 32).with_default(1),
                range("page_size", U8, 1, 64).with_default(24),
                int("grant_state", U8).with_default(0),
                int("grant_lifetime", U32).with_default(0),
            ],
        ),
        (
            SHOP_ITEMS,
            &["shop", "page", "place"],
            vec![
                reference("shop", SHOPS),
                reference("item", ITEMS),
                range("page", U32, 0, 255),
                range("place", U32, 0, 255),
                // Q-1743: a price the rules can take exactly (ARCH-050); a larger one is an invalid row.
                range("price", U64, 0, i128::from(EXACT_INTEGER_MAX)).nullable(),
                int("stock", U32).nullable(),
                int("restock", U32).with_default(0),
            ],
        ),
        (
            DROP_TABLES,
            &[],
            vec![
                int("id", U32).key(),
                enumeration("mode", &["each", "one_of"]).with_default("each"),
                range("rolls", U8, 1, 16).with_default(1),
            ],
        ),
        (
            DROP_ENTRIES,
            &["table", "index"],
            vec![
                reference("table", DROP_TABLES),
                range("index", U32, 0, 255),
                enumeration("kind", &["item", "table", "produce"]),
                int("value", U32),
                int("count_min", U32).with_default(1),
                int("count_max", U32).with_default(1),
                int("chance", U32),
                int("tier", U8).with_default(0),
            ],
        ),
        (
            PRODUCTION,
            &["code", "index"],
            vec![
                range("code", U32, 0, 65535),
                range("index", U32, 0, 65535),
                reference("item", ITEMS),
                int("weight", U32),
                int("level_min", U16).with_default(0),
                int("level_max", U16).with_default(0),
                int("nation", U8).with_default(0),
            ],
        ),
        (
            SERVICE_RECIPES,
            &["service", "id"],
            vec![
                reference("service", "item_services"),
                int("id", U32),
                enumeration("text", &["none", "required"]).with_default("none"),
                list(
                    "match",
                    ScalarType::Record(vec![
                        range("role", U8, 0, 15),
                        Column::scalar(
                            "condition",
                            ScalarType::String {
                                max_len: condition::MAX_BYTES,
                            },
                        ),
                    ]),
                    8,
                ),
                list(
                    "materials",
                    ScalarType::Record(vec![reference("item", ITEMS), int("count", U32)]),
                    8,
                ),
                int("cost", U64),
                chance(),
                outcome("success"),
                outcome("failure"),
            ],
        ),
    ] {
        let key = (!key.is_empty()).then(|| key.iter().map(|part| (*part).into()).collect());
        let schema = Schema::with_constraints(columns, key, Vec::new(), Vec::new()).map_err(|error| {
            DeclareError::Schema {
                table: name.into(),
                error,
            }
        })?;
        tables.declare(name, schema)?;
    }
    Ok(())
}

pub(crate) fn validate_compiled_shop_entries(
    profile: &crate::Profile,
    source: &dyn crate::ProfileSource,
    problems: &mut Vec<crate::Problem>,
) {
    if !source.is_complete() {
        return;
    }
    let mut open = |name| match profile.tables().open_from(source, name) {
        Ok(table) => Some(table),
        Err(
            crate::TableOpenError::UnknownTable(_)
            | crate::TableOpenError::Source {
                error: crate::SourceError::NotFound(_),
                ..
            },
        ) => None,
        Err(error) => {
            problems.push(crate::Problem::file(
                &crate::compiled_table_id(name),
                crate::ProblemKind::Invalid(error.to_string()),
            ));
            None
        }
    };
    let Some(shops) = open(SHOPS) else { return };
    let Some(entries) = open(SHOP_ITEMS) else { return };
    for row in entries.rows() {
        let Some(Value::UInt(shop)) = row.get("shop") else {
            continue;
        };
        let invalid = match shops.get(shop as u32) {
            Some(shop) => invalid_shop_coordinate(&row, shop.get("pages"), shop.get("page_size")),
            None => Some(("shop", "missing shop row")),
        };
        if let Some((column, message)) = invalid {
            problems.push(crate::Problem::key(
                &crate::compiled_table_id(SHOP_ITEMS),
                &format!("row {}.{column}", row.key()),
                crate::ProblemKind::Invalid(message.into()),
            ));
            return;
        }
    }
}

fn invalid_shop_coordinate(
    row: &cs_formats::table::RowRef<'_>,
    pages: Option<Value<'_>>,
    page_size: Option<Value<'_>>,
) -> Option<(&'static str, &'static str)> {
    for (column, limit, message) in [
        ("page", pages, "page index must be below the shop's pages"),
        (
            "place",
            page_size,
            "place index must be below the shop's page_size",
        ),
    ] {
        if matches!((row.get(column), limit), (Some(Value::UInt(index)), Some(Value::UInt(max))) if index >= max)
        {
            return Some((column, message));
        }
    }
    None
}

pub(crate) fn validate_values(
    profile: &crate::Profile,
    source: &dyn crate::ProfileSource,
    problems: &mut Vec<crate::Problem>,
) {
    let file = super::items::ITEMS_PROFILE;
    if let Some(model) = profile.str("ground.model")
        && let Some(kind) = source.asset_kind(model)
    {
        let limit = usize::try_from(cs_formats::gltf::Limits::default().max_glb_bytes).unwrap_or(usize::MAX);
        let valid = if kind == cs_pack_core::AssetKind::Mesh {
            source
                .read(model, limit)
                .map_err(|error| error.to_string())
                .and_then(|bytes| cs_formats::shape::validate(&bytes).map_err(|error| error.to_string()))
        } else {
            Err(format!("expected a shape mesh asset, found {kind}"))
        };
        if let Err(message) = valid {
            problems.push(crate::Problem::key(
                file,
                "ground.model",
                crate::ProblemKind::Invalid(format!("{model:?}: {message}")),
            ));
        }
    }
    if let Some(value) = profile.str("repair.cannot_when")
        && let Err(message) = condition::validate(value, |name| condition_field(profile.tables(), name))
    {
        problems.push(crate::Problem::key(
            file,
            "repair.cannot_when",
            crate::ProblemKind::Invalid(message.into()),
        ));
    }
}

fn condition_field(tables: &crate::EffectiveTables, name: &str) -> bool {
    matches!(
        name,
        "number"
            | "variant"
            | "base"
            | "count"
            | "durability"
            | "state"
            | "true"
            | "false"
            | "worn"
            | "holds_character"
            | "requirement_failed"
            | "friend"
            | "familiar.level"
            | "familiar.kind"
            | "familiar.satiety"
    ) || name.starts_with("prop.")
        || name.starts_with("player.")
        || [ITEMS, super::items::ITEM_VARIANTS].into_iter().any(|table| {
            tables
                .schema(table)
                .is_some_and(|schema| schema.column(name).is_some())
        })
}

pub(super) fn validate_table(
    file: &str,
    name: &str,
    table: &Table,
    lookup: &mut impl FnMut(&str, KeyRef<'_>) -> Option<bool>,
) -> Result<(), String> {
    let mut service = None;
    let mut recipes = 0;
    for row in table.rows() {
        let bad = |column: &str, message: &str| {
            format!(
                "{file}: table {name}, row key {}, column {column}: {message}",
                row.key()
            )
        };
        match name {
            SHOP_ITEMS => {
                if let Some((column, message)) =
                    invalid_shop_coordinate(&row, Some(Value::UInt(32)), Some(Value::UInt(64)))
                {
                    return Err(bad(column, message));
                }
            }
            DROP_ENTRIES => {
                let Some(Value::UInt(value)) = row.get("value") else {
                    continue;
                };
                let key = KeyRef::U32(value as u32);
                match row.get("kind") {
                    Some(Value::Enum { name: "table", .. }) if lookup(DROP_TABLES, key) == Some(false) => {
                        return Err(bad("value", "missing nested drop table"));
                    }
                    Some(Value::Enum { name: "produce", .. }) if value > u64::from(u16::MAX) => {
                        return Err(bad("value", "production code exceeds u16"));
                    }
                    _ => {}
                }
            }
            PRODUCTION if row.index() >= 1_000_000 => {
                return Err(bad("code", "production exceeds 1,000,000 rows"));
            }
            SERVICE_RECIPES => {
                validate_recipe_conditions(&row, |_| true).map_err(|message| bad("match", message))?;
                let current = row.get("service");
                if matches!(current, Some(Value::UInt(id)) if id > u64::from(u16::MAX)) {
                    return Err(bad("service", "service ID exceeds u16"));
                }
                if current != service {
                    service = current;
                    recipes = 0;
                }
                recipes += 1;
                if recipes > 65_536 {
                    return Err(bad("id", "service exceeds 65,536 recipes"));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Columns whose existing CSTBL references carry full item numbers.
pub fn is_item_number_reference(name: &str, column: &str) -> bool {
    matches!(
        (name, column),
        (SHOP_ITEMS, "item") | (SERVICE_RECIPES, "materials.item")
    )
}

/// Checks full item numbers in shops, direct drops, and recipe materials when the items table is available.
/// The report flag is true for a recipe material warning and false for a refusal.
pub fn validate_item_numbers(
    profile: &crate::Profile,
    name: &str,
    table: &Table,
    items: Option<&Table>,
    variants: Option<&Table>,
    mut report: impl FnMut(bool, String),
) {
    let Some(items) = items else { return };
    let divisor = profile
        .int(VARIANT_DIVISOR)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or_default();
    let fallback = profile.str(MISSING_VARIANT) == Some("base");
    for row in table.rows() {
        let mut check = |column: &str, number, warning| {
            if let Value::UInt(number) = number
                && let Ok(number) = u32::try_from(number)
                && let Err(error) = resolve_rows(Some(items), variants, divisor, fallback, number)
            {
                report(
                    warning,
                    format!("row key {}, column {column}: {error}", row.key()),
                );
            }
        };
        match name {
            SHOP_ITEMS => {
                if let Some(number) = row.get("item") {
                    check("item", number, false);
                }
            }
            DROP_ENTRIES => {
                if matches!(row.get("kind"), Some(Value::Enum { name: "item", .. }))
                    && let Some(number @ Value::UInt(1..)) = row.get("value")
                {
                    check("value", number, false);
                }
            }
            SERVICE_RECIPES => {
                if let Some(Value::List(materials)) = row.get("materials") {
                    for (index, material) in materials.iter().enumerate() {
                        if let Some(item) = material.record_fields().and_then(|mut fields| {
                            fields.find_map(|(name, value)| (name == "item").then_some(value))
                        }) {
                            check(&format!("materials[{index}].item"), item.clone(), true);
                        }
                    }
                }
            }
            _ => return,
        }
    }
}

fn validate_recipe_conditions(
    row: &cs_formats::table::RowRef<'_>,
    field: impl Fn(&str) -> bool,
) -> Result<(), &'static str> {
    if let Some(Value::List(matches)) = row.get("match") {
        for entry in matches {
            if let Some(fields) = entry.record_fields() {
                for (name, value) in fields {
                    if let ("condition", Value::Str(value)) = (name, value) {
                        condition::validate(value, &field)?;
                    }
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_recipe_table(
    tables: &crate::EffectiveTables,
    table: &Table,
) -> Result<(), Box<crate::Problem>> {
    for row in table.rows() {
        validate_recipe_conditions(&row, |name| condition_field(tables, name)).map_err(|message| {
            Box::new(crate::Problem::key(
                &crate::compiled_table_id(SERVICE_RECIPES),
                &format!("row {}.match", row.key()),
                crate::ProblemKind::Invalid(message.into()),
            ))
        })?;
    }
    Ok(())
}
