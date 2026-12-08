//! Independent ISV-010, ISV-011 and ISV-014 inventory expectations for the exit session.

use std::collections::BTreeMap;

use cs_formats::table::{ColumnType, ScalarType, Value};
use cs_profile::engine::items::{ITEM_VARIANTS, ITEMS};
use cs_profile::items::condition::{Condition, Context, FieldKind, Value as Field};
use cs_server::content::ContentBundle;
use cs_world::items::{ItemCatalog, ItemValue, ItemView};

use super::{Arg, Item, Place, column, field, ledger::Places, name, number, records, rows, rules};

struct Area {
    size: u16,
    weight: bool,
    enabled_by: Option<Place>,
    accept: Condition,
    place_accept: Vec<Condition>,
    distinct: Option<String>,
}

impl Area {
    fn plain(size: u16, weight: bool) -> Self {
        Self {
            size,
            weight,
            enabled_by: None,
            accept: Condition::always(true),
            place_accept: Vec::new(),
            distinct: None,
        }
    }
}

pub(super) struct Layout {
    pub worn: u8,
    areas: BTreeMap<u8, Area>,
    bags: Vec<u8>,
    state_flags: BTreeMap<u8, Vec<String>>,
}

impl Layout {
    pub(super) fn read(content: &ContentBundle) -> Self {
        let state_flags = rows(content, "item_states")
            .filter_map(|row| {
                let Value::Flags(flags) = row.get("flags")? else {
                    return None;
                };
                Some((
                    number(row.get("id")).try_into().unwrap(),
                    flags.names().map(str::to_owned).collect(),
                ))
            })
            .collect();
        if !content.tables.contains_key("inventory_areas") {
            return Self {
                worn: 0,
                areas: BTreeMap::from([
                    (0, Area::plain(1, true)),
                    (1, Area::plain(32, true)),
                    (2, Area::plain(96, false)),
                ]),
                bags: vec![1],
                state_flags,
            };
        }
        let mut worn = None;
        let mut areas = BTreeMap::new();
        let mut bags = Vec::new();
        for row in rows(content, "inventory_areas") {
            let id = number(row.get("id")).try_into().unwrap();
            let kind = name(row.get("kind"));
            match kind {
                "worn" => worn = Some(id),
                "bag" | "extra" => bags.push((kind == "extra", id)),
                "companion" => continue, // The exit session has no summon.
                _ => (),
            }
            let parse = |text| {
                Condition::parse(text, |key| condition_field(content, key))
                    .unwrap_or_else(|error| panic!("inventory_areas row {id}: {error}"))
            };
            areas.insert(
                id,
                Area {
                    size: number(row.get("size")).try_into().unwrap(),
                    weight: kind != "storage" && row.get("weight") == Some(Value::Bool(true)),
                    enabled_by: row
                        .get("enabled_by")
                        .filter(|value| *value != Value::Null)
                        .map(|record| {
                            (
                                number(field(&record, "area")).try_into().unwrap(),
                                number(field(&record, "index")).try_into().unwrap(),
                            )
                        }),
                    accept: parse(name(row.get("accept"))),
                    place_accept: records(row.get("place_accept"))
                        .into_iter()
                        .map(|value| parse(name(Some(value))))
                        .collect(),
                    distinct: row
                        .get("distinct")
                        .filter(|value| *value != Value::Null)
                        .map(|value| name(Some(value)).to_owned()),
                },
            );
        }
        bags.sort_unstable();
        Self {
            worn: worn.expect("one worn area"),
            areas,
            bags: bags.into_iter().map(|(_, id)| id).collect(),
            state_flags,
        }
    }

    fn size(&self, id: u8, catalog: &ItemCatalog, places: &Places) -> u16 {
        let area = &self.areas[&id];
        let Some(enabler) = area.enabled_by else {
            return area.size;
        };
        if !self.exists(enabler, catalog, places) {
            return 0;
        }
        places
            .get(&enabler)
            .and_then(|item| catalog.resolve(item.number))
            .map_or(0, |view| {
                column(view, "capacity")
                    .min(u32::from(area.size))
                    .try_into()
                    .unwrap()
            })
    }

    pub(super) fn exists(&self, (area, index): Place, catalog: &ItemCatalog, places: &Places) -> bool {
        if area == self.worn {
            return u8::try_from(index)
                .ok()
                .is_some_and(|slot| catalog.slots().get(slot).is_some());
        }
        self.areas.contains_key(&area) && index < self.size(area, catalog, places)
    }

    pub(super) fn weight(&self, catalog: &ItemCatalog, places: &Places) -> u32 {
        let total = places
            .iter()
            .filter(|&(&(area, index), _)| {
                self.areas[&area].weight && self.exists((area, index), catalog, places)
            })
            .map(|(_, item)| {
                u64::from(column(catalog.resolve(item.number).unwrap(), "weight")) * u64::from(item.count)
            })
            .fold(0, u64::saturating_add);
        u32::try_from(total).unwrap_or(u32::MAX)
    }
}

fn condition_field(content: &ContentBundle, key: &str) -> Option<FieldKind> {
    if let Some(column) = [ITEMS, ITEM_VARIANTS]
        .into_iter()
        .find_map(|table| content.profile.tables().schema(table)?.column(key))
    {
        return Some(match column.ty {
            ColumnType::Scalar(ScalarType::Bool) => FieldKind::Bool,
            ColumnType::Scalar(ScalarType::Flags { .. }) => FieldKind::Flags,
            ColumnType::Scalar(ScalarType::Int { .. } | ScalarType::Float { .. }) => FieldKind::Number,
            ColumnType::Scalar(
                ScalarType::String { .. }
                | ScalarType::Enum { .. }
                | ScalarType::Text
                | ScalarType::Asset { .. },
            ) => FieldKind::Name,
            ColumnType::List { .. } | ColumnType::Array { .. } => FieldKind::List,
            _ => FieldKind::Value,
        });
    }
    if key.starts_with("player.mark.") {
        return Some(FieldKind::Bool);
    }
    if key.starts_with("check.") {
        return Some(FieldKind::Number);
    }
    (key.starts_with("player.")
        || key.starts_with("prop.")
        || key.starts_with("familiar.")
        || matches!(
            key,
            "number" | "base" | "variant" | "count" | "durability" | "state"
        ))
    .then_some(FieldKind::Value)
}

pub(super) struct Placement<'a> {
    pub layout: &'a Layout,
    pub catalog: &'a ItemCatalog,
    pub content: &'a ContentBundle,
    pub rules: &'a rules::Rules,
    pub player: &'a Arg,
}

type Additions = Vec<(Place, u32)>;

impl Placement<'_> {
    pub(super) fn accepts(&self, place: Place, item: Item, places: &Places) -> bool {
        let area = &self.layout.areas[&place.0];
        let candidate = self.context(item, true);
        if !area.accept.evaluate(&candidate)
            || area
                .place_accept
                .get(usize::from(place.1))
                .is_some_and(|condition| !condition.evaluate(&candidate))
        {
            return false;
        }
        let Some(key) = &area.distinct else { return true };
        let Some(value) = candidate.value(key) else {
            return false;
        };
        !places
            .range((place.0, 0)..=(place.0, u16::MAX))
            .any(|(&other, &item)| {
                other != place && self.context(item, false).value(key) == Some(value.clone())
            })
    }

    pub(super) fn empty_in_area(&self, area: u8, item: Item, places: &Places) -> Option<Place> {
        (0..self.layout.size(area, self.catalog, places))
            .map(|index| (area, index))
            .find(|place| !places.contains_key(place) && self.accepts(*place, item, places))
    }

    pub(super) fn empty_in_bags(&self, item: Item, places: &Places) -> Option<Place> {
        self.layout
            .bags
            .iter()
            .find_map(|&area| self.empty_in_area(area, item, places))
    }

    pub(super) fn put(&self, before: &Places, template: Item) -> Option<(Places, Additions)> {
        let view = self.catalog.resolve(template.number).unwrap();
        assert_eq!(column(view, "lifetime"), 0, "select permanent exit items");
        let max = column(view, "stack_max").max(1);
        let mut places = before.clone();
        let mut remaining = template.count;
        let mut added = Vec::new();
        // Try all compatible stacks before trying any empty slot.
        'passes: for merging in [true, false] {
            for &area in &self.layout.bags {
                let size = self.layout.size(area, self.catalog, &places);
                for index in 0..size {
                    if remaining == 0 {
                        break 'passes;
                    }
                    let place = (area, index);
                    let (mut resulting, prior) = match places.get(&place) {
                        // Scenario items are permanent, so their expiry is always absent.
                        Some(item)
                            if merging && item.number == template.number && item.state == template.state =>
                        {
                            (*item, item.count)
                        }
                        None if !merging => (template, 0),
                        _ => continue,
                    };
                    let count = remaining.min(max.saturating_sub(prior));
                    resulting.count = prior + count;
                    if count != 0 && self.accepts(place, resulting, &places) {
                        places.insert(place, resulting);
                        added.push((place, count));
                        remaining -= count;
                    }
                }
            }
        }
        if remaining == 0 {
            added.sort_unstable_by_key(|&(place, _)| place);
            Some((places, added))
        } else {
            None
        }
    }

    fn context(&self, item: Item, checks: bool) -> Candidate<'_> {
        let view = self.catalog.resolve(item.number).unwrap();
        let check_values = if checks {
            self.rules.call("item_check_values", || {
                vec![self.player.clone(), rules::item_view(self.content, view, item)]
            })
        } else {
            None
        };
        Candidate {
            item,
            view,
            player: self.player,
            divisor: self.catalog.profile().variant_divisor(),
            flags: self
                .layout
                .state_flags
                .get(&item.state)
                .map_or(&[], Vec::as_slice),
            check_values,
        }
    }
}

struct Candidate<'a> {
    item: Item,
    view: ItemView<'a>,
    player: &'a Arg,
    divisor: u32,
    flags: &'a [String],
    check_values: Option<Arg>,
}

impl Context for Candidate<'_> {
    fn value(&self, key: &str) -> Option<Field<'_>> {
        let integer = match key {
            "number" => self.item.number.into(),
            "base" => self.view.base().into(),
            "variant" => self.item.number.checked_rem(self.divisor).unwrap_or(0).into(),
            "count" => self.item.count.into(),
            "durability" => self.item.durability.into(),
            "state" => self.item.state.into(),
            "flags" => {
                let mut flags = self
                    .flags
                    .iter()
                    .map(|flag| Field::Name(flag))
                    .collect::<Vec<_>>();
                if let Some(ItemValue::Flags(base)) = self.view.get(key) {
                    flags.extend(base.names().map(Field::Name));
                }
                return Some(Field::List(flags));
            }
            _ if key.starts_with("prop.") => return Some(Field::Null),
            _ if key.starts_with("check.") => {
                return Some(
                    self.check_values
                        .as_ref()
                        .and_then(|values| values.field(&key[6..]))
                        .and_then(|value| value.as_real())
                        .map_or(Field::Null, Field::Float),
                );
            }
            _ if key.starts_with("player.mark.") => {
                return Some(Field::Bool(
                    self.player
                        .field(&key[12..])
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false),
                ));
            }
            _ if key.starts_with("player.") => {
                let key = match &key[7..] {
                    "rank" => "rank_mark",
                    key => key,
                };
                return match self
                    .player
                    .field(key)
                    .or_else(|| self.player.field("stats")?.field(key))
                    .unwrap_or(Arg::Nil)
                {
                    Arg::Nil => Some(Field::Null),
                    Arg::Int(value) => Some(Field::Int(value.into())),
                    Arg::Real(value) => Some(Field::Float(value)),
                    Arg::Bool(value) => Some(Field::Bool(value)),
                    _ => None,
                };
            }
            _ => return rules::condition_value(self.view.get(key)?),
        };
        Some(Field::Int(integer))
    }
}
