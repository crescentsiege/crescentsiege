use std::collections::{BTreeMap, BTreeSet};

use cs_formats::table::{ColumnType, ScalarType, Value as Column};

use crate::{
    EffectiveTables, Problem, ProblemKind, Profile, ProfileSource,
    engine::{
        companion_tables::ITEM_PROPS,
        items::{ITEM_VARIANTS, ITEMS},
    },
    items::condition::{Condition, FieldKind},
};

use super::{FILE, Options, Rows, StatusText};

/// Conditions compiled at load. Grammar and evaluation are shared with the server.
#[derive(Debug, Clone, Default)]
pub struct Conditions(BTreeMap<String, Condition>);

impl Conditions {
    pub fn get(&self, source: &str) -> Option<&Condition> {
        self.0.get(source)
    }
}

#[derive(Clone, Copy)]
enum Scope {
    Item,
    Equip,
    RightClick,
    Tooltip,
    Status,
}

struct Fields<'a> {
    tables: &'a EffectiveTables,
    deferred: bool,
    stats: BTreeSet<String>,
    props: BTreeSet<String>,
    marks: BTreeSet<String>,
}

impl Fields<'_> {
    fn kind(&self, scope: Scope, name: &str) -> Option<FieldKind> {
        use FieldKind::{Bool, Number, Value};
        if matches!(scope, Scope::Status) {
            return if let Some(stat) = name.strip_prefix("stat.") {
                let key = stat
                    .strip_suffix(".base")
                    .or_else(|| stat.strip_suffix(".bonus"))
                    .unwrap_or(stat);
                (self.deferred || self.stats.contains(key)).then_some(Value)
            } else {
                matches!(
                    name,
                    "name"
                        | "level"
                        | "class"
                        | "race"
                        | "nation"
                        | "experience"
                        | "experience_next"
                        | "hp"
                        | "hp_max"
                        | "mp"
                        | "mp_max"
                        | "weight"
                        | "capacity"
                        | "money"
                )
                .then_some(Value)
            };
        }
        match (scope, name) {
            (Scope::RightClick, "area") | (Scope::Equip, "slot") => return Some(Number),
            (Scope::Equip, "player.mark.disarmed") => return Some(Bool),
            // IWN-058A (Q-2596): `compare_with`, true when a worn item to compare with exists and the hovered one is
            // not worn.
            (Scope::Equip, "requirement_failed")
            | (Scope::RightClick, "worn" | "holds_character")
            | (Scope::Tooltip, "compare_with") => {
                return Some(Bool);
            }
            (
                Scope::Tooltip,
                "expires_in" | "buy_price" | "sell_price" | "repair_price" | "currency" | "stall_price"
                | "mall_price" | "mall_count" | "mall_left" | "sealed_name" | "sealed_level"
                | "sealed_progress" | "sealed_race" | "sealed_class",
            ) => return Some(Value),
            (
                _,
                "number" | "base" | "variant" | "count" | "durability" | "state" | "ctx" | "familiar.level"
                | "familiar.kind" | "familiar.satiety",
            ) => return Some(Value),
            _ => {}
        }
        if name.strip_prefix("check.").is_some_and(|key| !key.is_empty()) {
            return Some(Number);
        }
        if let Some(mark) = name.strip_prefix("player.mark.") {
            return (self.marks.contains(mark)
                || matches!(
                    mark,
                    "friend"
                        | "blocked"
                        | "own_clan"
                        | "allied_clan"
                        | "clan_battle_opponent"
                        | "clan_war"
                        | "reported"
                        | "event"
                        | "hostile"
                        | "party"
                        | "in_party"
                        | "party_leader"
                        | "recruiting"
                ))
            .then_some(Bool);
        }
        if let Some(stat) = name.strip_prefix("player.") {
            return (matches!(
                stat,
                "level"
                    | "race"
                    | "class"
                    | "nation"
                    | "form"
                    | "rank"
                    | "title"
                    | "money"
                    | "weight"
                    | "capacity"
            ) || self.deferred
                || self.stats.contains(stat))
            .then_some(Value);
        }
        if let Some(prop) = name.strip_prefix("prop.") {
            return (self.deferred || self.props.contains(prop)).then_some(Value);
        }
        column_kind(self.tables, name)
    }
}

/// The kind of a column of the combined item view (ITM-027), from either item table.
fn column_kind(tables: &EffectiveTables, name: &str) -> Option<FieldKind> {
    use FieldKind::{Bool, Flags, List, Name, Number, Value};
    let ty = [ITEMS, ITEM_VARIANTS]
        .into_iter()
        .find_map(|table| tables.schema(table)?.column(name).map(|col| &col.ty));
    ty.map(|ty| match ty {
        ColumnType::Scalar(ScalarType::Bool) => Bool,
        ColumnType::Scalar(ScalarType::Flags { .. }) => Flags,
        ColumnType::Scalar(ScalarType::Int { .. } | ScalarType::Float { .. }) => Number,
        ColumnType::Scalar(
            ScalarType::String { .. } | ScalarType::Enum { .. } | ScalarType::Text | ScalarType::Asset { .. },
        ) => Name,
        ColumnType::Array { .. } | ColumnType::List { .. } => List,
        _ => Value,
    })
}

/// Parse conditions on the combined item view alone (ITM-087): its columns and `number`, `base` and
/// `variant`, without instance, player or window fields.
pub(crate) fn view_parser(
    tables: &EffectiveTables,
) -> impl Fn(&str) -> Result<Condition, crate::items::condition::ParseError> {
    move |text| {
        Condition::parse(text, |name| match name {
            "number" | "base" | "variant" => Some(FieldKind::Value),
            _ => column_kind(tables, name),
        })
    }
}

impl<'a> Fields<'a> {
    fn new(tables: &'a EffectiveTables, source: Option<&dyn ProfileSource>) -> Self {
        let keys = |table, column| {
            source
                .and_then(|source| tables.open_from(source, table).ok())
                .map_or_else(BTreeSet::new, |table| {
                    table
                        .rows()
                        .filter_map(|row| match row.get(column) {
                            Some(Column::Str(s)) => Some(s.to_owned()),
                            _ => None,
                        })
                        .collect()
                })
        };
        Self {
            tables,
            deferred: source.is_none_or(|source| !source.is_complete()),
            stats: keys("stats", "key"),
            props: keys(ITEM_PROPS, "key"),
            // ISV-081: a buff mark of the skills spec is an SKS-058 state, declared by `statuses.states`.
            marks: tables
                .schema("statuses")
                .and_then(|schema| schema.column("states"))
                .and_then(|column| match &column.ty {
                    ColumnType::Scalar(ScalarType::Flags { values }) => {
                        Some(values.iter().cloned().collect())
                    }
                    _ => None,
                })
                .unwrap_or_default(),
        }
    }
}

/// Parse table conditions using the effective item schemas. Player stats and properties are
/// resolved when the composed profile can read their tables.
pub(crate) fn item_parser(
    tables: &EffectiveTables,
) -> impl Fn(&str) -> Result<Condition, crate::items::condition::ParseError> {
    let fields = Fields::new(tables, None);
    move |text| Condition::parse(text, |name| fields.kind(Scope::Item, name))
}

pub(super) fn validate(
    profile: &Profile,
    source: &dyn ProfileSource,
    options: &Options<'_>,
    rows: &Rows,
    problems: &mut Vec<Problem>,
) -> Conditions {
    let fields = Fields::new(profile.tables(), Some(source));
    let mut conditions = Conditions::default();
    let mut check =
        |key: &str, text: &str, scope| match Condition::parse(text, |name| fields.kind(scope, name)) {
            Ok(condition) => {
                conditions.0.insert(text.into(), condition);
            }
            Err(error) => {
                let file = match profile.origin(key.split('[').next().unwrap_or(key)) {
                    Some(crate::Origin::File(file)) => file,
                    _ => FILE,
                };
                problems.push(Problem::key(file, key, ProblemKind::Invalid(error.to_string())));
            }
        };

    check("iwn.shop.sell_confirm", options.shop_sell_confirm, Scope::Item);
    check("iwn.hotkey.accept", options.hotkey_accept, Scope::Item);

    macro_rules! list {
        ($rows:expr, $key:literal, $field:ident, $scope:ident) => {
            for (index, row) in $rows.iter().enumerate() {
                check(
                    &format!(concat!($key, "[{}].", stringify!($field)), index),
                    &row.$field,
                    Scope::$scope,
                );
            }
        };
    }
    list!(rows.tints, "iwn.tints", when, Item);
    list!(rows.count_rules, "iwn.count_rules", when, Item);
    list!(rows.sounds, "iwn.sounds", when, Item);
    list!(rows.equip_checks, "iwn.equip_checks", fail_when, Equip);
    list!(rows.right_click, "iwn.inventory.right_click", when, RightClick);
    list!(rows.durability_parts, "iwn.durability.parts", when, Item);
    list!(rows.hotkey_zone_rules, "hotkeys.zone_rules", when, Item);
    list!(rows.status_titles, "iwn.status.titles", when, Status);
    list!(rows.status_warnings, "iwn.status.warnings", when, Status);
    list!(rows.tooltip_lines, "tooltip.lines", when, Tooltip);

    for (i, line) in rows.status_lines.iter().enumerate() {
        if let StatusText::Rules(rules) = &line.text {
            for (j, rule) in rules.iter().enumerate() {
                check(
                    &format!("iwn.status.lines[{i}].text[{j}].when"),
                    &rule.when,
                    Scope::Status,
                );
            }
        }
        for (j, rule) in line.colours.iter().enumerate() {
            check(
                &format!("iwn.status.lines[{i}].colours[{j}].when"),
                &rule.when,
                Scope::Status,
            );
        }
    }
    for (i, line) in rows.tooltip_lines.iter().enumerate() {
        for (j, rule) in line.colours.iter().enumerate() {
            if rule.when != "default" {
                check(
                    &format!("tooltip.lines[{i}].colours[{j}].when"),
                    &rule.when,
                    Scope::Tooltip,
                );
            }
        }
    }
    for (key, service) in &rows.services {
        for (i, rule) in service.refusals.iter().enumerate() {
            check(
                &format!("iwn.services.{key}.refusals[{i}].when"),
                &rule.when,
                Scope::Item,
            );
        }
        for (i, rule) in service.failures.iter().enumerate() {
            check(
                &format!("iwn.services.{key}.failures[{i}].when"),
                &rule.when,
                Scope::Item,
            );
        }
        for (i, rule) in service.confirms.iter().enumerate() {
            check(
                &format!("iwn.services.{key}.confirms[{i}].when"),
                &rule.when,
                Scope::Item,
            );
        }
        for (i, rule) in service.text_when.iter().enumerate() {
            check(
                &format!("iwn.services.{key}.text_when[{i}].condition"),
                &rule.condition,
                Scope::Item,
            );
        }
    }
    for (key, service) in &rows.services {
        if let Some(rule) = &service.level_from
            && fields.kind(Scope::Item, &rule.column).is_none()
        {
            super::invalid(
                problems,
                &format!("iwn.services.{key}.level_from.column"),
                "unknown item column",
            );
        }
    }
    for name in [
        super::super::companion_tables::INVENTORY_AREAS,
        super::super::companion_tables::ITEM_SERVICES,
    ] {
        let Ok(table) = profile.tables().open_from(source, name) else {
            continue;
        };
        let file = crate::compiled_table_id(name);
        for row in table.rows() {
            for (column, text) in super::super::companion_tables::conditions(name, &row) {
                match Condition::parse(text, |name| fields.kind(Scope::Item, name)) {
                    Ok(condition) => {
                        conditions.0.insert(text.into(), condition);
                    }
                    Err(error) => problems.push(Problem::key(
                        &file,
                        &format!("row {}, column {column}", row.key()),
                        ProblemKind::Invalid(error.to_string()),
                    )),
                }
            }
        }
    }
    conditions
}

pub(crate) fn defaults(profile: &Profile) -> Conditions {
    validate(
        profile,
        &crate::MemorySource::new(),
        &Options::from_profile(profile),
        &Rows::from_profile(profile),
        &mut Vec::new(),
    )
}
