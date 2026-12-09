//! Plan inventory moves against an unchanged copy, then validate the final equipment.

use cs_formats::table::{KeyRef, Value as Column};
use cs_profile::engine::items_ui::layouts::matches_inventory_area;
use cs_profile::items::condition::{Condition, Context, FieldKind, Value};
use cs_world::items::ItemValue;

use super::core::{Changes, Copy, Data, Place, Places};
use crate::session::messages::{ItemCode, ItemInst, TradePhase};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AreaKind {
    Worn,
    Bag,
    Extra,
    Storage,
    Companion,
}

#[derive(Debug)]
pub struct Area<'a> {
    pub id: u8,
    pub key: &'a str,
    pub kind: AreaKind,
    pub size: u16,
    pub enabled_by: Option<Place>,
    pub accept: &'a str,
    pub place_accept: Vec<&'a str>,
    pub distinct: Option<&'a str>,
    pub destroy: bool,
    pub repair: bool,
    pub sell: bool,
    pub trade: bool,
    pub use_items: bool,
    pub locked_out: bool,
    pub weight: bool,
}

impl Area<'_> {
    pub(crate) fn matches_reference(&self, reference: &str) -> bool {
        matches_inventory_area(reference, self.id, self.key)
    }

    pub fn has_place(&self, data: &Data<'_>, index: u16) -> bool {
        if self.size == 0 {
            return false;
        }
        if self.kind == AreaKind::Worn {
            return data
                .tables
                .get("equipment_slots")
                .map_or(index < 2, |slots| slots.get(u32::from(index)).is_some());
        }
        index < self.size
    }

    fn free_area(&self) -> bool {
        matches!(self.kind, AreaKind::Bag | AreaKind::Extra | AreaKind::Companion)
    }
}

impl Copy {
    pub fn areas<'a>(&self, data: &'a Data<'_>) -> Vec<Area<'a>> {
        let size = |id| self.areas.get(&id).copied().unwrap_or_default();
        if let Some(table) = data.tables.get("inventory_areas") {
            return table
                .rows()
                .filter_map(|row| {
                    let KeyRef::U32(id) = row.key() else { return None };
                    let id = u8::try_from(id).ok()?;
                    let string = |key| match row.get(key) {
                        Some(Column::Str(value) | Column::Enum { name: value, .. }) => Some(value),
                        _ => None,
                    };
                    let flag = |key| row.get(key) == Some(Column::Bool(true));
                    let key = string("key")?;
                    let kind = match string("kind")? {
                        "worn" => AreaKind::Worn,
                        "bag" => AreaKind::Bag,
                        "extra" => AreaKind::Extra,
                        "storage" => AreaKind::Storage,
                        "companion" => AreaKind::Companion,
                        _ => return None,
                    };
                    let enabled_by = row.get("enabled_by").and_then(|record| {
                        let field = |key| {
                            record.record_fields()?.find_map(|(name, value)| match value {
                                Column::UInt(value) if name == key => Some(*value),
                                _ => None,
                            })
                        };
                        Some((
                            u8::try_from(field("area")?).ok()?,
                            u16::try_from(field("index")?).ok()?,
                        ))
                    });
                    let place_accept = match row.get("place_accept") {
                        Some(Column::List(values)) => values
                            .into_iter()
                            .map(|value| match value {
                                Column::Str(when) => when,
                                _ => "",
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                    let size = self
                        .storage
                        .as_ref()
                        .filter(|storage| storage.area == id)
                        .map_or_else(|| size(id), |storage| storage.size);
                    Some(Area {
                        id,
                        key,
                        kind,
                        size,
                        enabled_by,
                        accept: string("accept").unwrap_or_default(),
                        place_accept,
                        distinct: string("distinct"),
                        destroy: flag("destroy"),
                        repair: flag("repair"),
                        sell: flag("sell"),
                        trade: flag("trade"),
                        use_items: flag("use"),
                        locked_out: flag("locked_out"),
                        weight: flag("weight"),
                    })
                })
                .collect();
        }
        [
            (0, "worn", AreaKind::Worn),
            (1, "bag", AreaKind::Bag),
            (2, "storage", AreaKind::Storage),
        ]
        .into_iter()
        .map(|(id, key, kind)| Area {
            id,
            key,
            kind,
            size: self
                .storage
                .as_ref()
                .filter(|storage| storage.area == id)
                .map_or_else(|| size(id), |storage| storage.size),
            enabled_by: None,
            accept: "",
            place_accept: Vec::new(),
            distinct: None,
            destroy: true,
            repair: true,
            sell: true,
            trade: true,
            use_items: true,
            locked_out: false,
            weight: kind != AreaKind::Storage,
        })
        .collect()
    }
}

#[derive(Debug)]
pub enum Refusal {
    Code(ItemCode),
    Equip {
        text: String,
        colour: u32,
    },
    /// Refused without a message: the icon returns and nothing is sent (IWN-012's wrong slot, Q-1580).
    Silent,
}

impl From<ItemCode> for Refusal {
    fn from(code: ItemCode) -> Self {
        Self::Code(code)
    }
}

pub fn slots(data: &Data<'_>, inst: &ItemInst, column: &str) -> Vec<u16> {
    match data.item(inst.item).and_then(|view| view.get(column)) {
        Some(ItemValue::List(list)) => list
            .into_iter()
            .filter_map(|value| match value {
                Column::UInt(n) => u16::try_from(n).ok(),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub fn auto_equip_slot(data: &Data<'_>, places: &Places, worn: u8, inst: &ItemInst) -> Option<u16> {
    let candidates = slots(data, inst, "slots");
    cs_profile::rules::default_auto_equip_slot(&candidates, |slot| {
        places.contains_key(&(worn, slot)) || blocked(data, places, worn, slot)
    })
}

fn blocked(data: &Data<'_>, places: &Places, worn: u8, slot: u16) -> bool {
    places
        .range((worn, 0)..=(worn, u16::MAX))
        .any(|(&(_, other), item)| other != slot && slots(data, item, "blocks").contains(&slot))
}

pub fn meets_character_requirements(data: &Data<'_>, inst: &ItemInst) -> bool {
    let Some(view) = data.item(inst.item) else {
        return false;
    };
    let player = data.player;
    let levels = |column| {
        view.get(column)
            .and_then(|value| value.as_u32())
            .unwrap_or_default()
    };
    let level = u32::from(player.level);
    let list_contains = |column, n| matches!(view.get(column), Some(ItemValue::List(ids)) if ids.is_empty() || ids.contains(&Column::UInt(n)));
    list_contains("races", u64::from(player.race))
        && list_contains("classes", u64::from(player.class))
        && level >= levels("level_min")
        && (levels("level_max") == 0 || level <= levels("level_max"))
}

/// IWN-012's `requirement_failed` inverted, for a destination slot in the item's `slots`: no worn item blocks the
/// slot, none of the item's `blocks` is worn, and the shared rule `can_equip` (ITM-040, Q-1580) allows it. An
/// unscripted rule is ITM-040's default checks, as the server's fallback.
fn can_equip(data: &Data<'_>, places: &Places, (worn, slot): Place, inst: &ItemInst) -> bool {
    if blocked(data, places, worn, slot)
        || slots(data, inst, "blocks")
            .into_iter()
            .any(|other| other != slot && places.contains_key(&(worn, other)))
    {
        return false;
    }
    let candidate = places
        .range((worn, 0)..=(worn, u16::MAX))
        .map(|(&(_, index), item)| (index, item));
    if let Some(allowed) = data.scripted_can_equip(candidate, slot, inst) {
        return allowed;
    }
    if !meets_character_requirements(data, inst) {
        return false;
    }
    let context = data.context(inst, "inventory");
    data.item_profile.is_none_or(|profile| {
        profile.requirements().iter().all(|(stat, column)| {
            let numeric = |value| match value {
                Value::Int(n) => Some(n as f64),
                Value::Float(n) => Some(n),
                _ => None,
            };
            let need = context.value(column).and_then(numeric).unwrap_or_default();
            need <= 0.0
                || context
                    .value(&format!("player.{stat}"))
                    .and_then(numeric)
                    .is_some_and(|actual| actual >= need)
        })
    })
}

// ISV-140's shared default (Q-348). Keep the same input and single call site when client rules run.
pub fn can_move(_data: &Data<'_>, _worn: &Places, _item: &ItemInst, _from: Place, _to: Place) -> ItemCode {
    ItemCode::Ok
}

fn check_equip(data: &Data<'_>, final_places: &Places, at: Place, inst: &ItemInst) -> Result<(), Refusal> {
    let mut context = data.context(inst, "inventory");
    context.worn = true;
    context.slot = Some(at.1);
    // A slot outside the item's `slots` is placement, not a requirement (IWN-012, Q-1580).
    let wrong_slot = !slots(data, inst, "slots").contains(&at.1);
    context.requirement_failed = !wrong_slot && !can_equip(data, final_places, at, inst);
    if let Some(row) = data
        .rows
        .equip_checks
        .iter()
        .find(|row| data.matches(&row.fail_when, &context))
    {
        return Err(Refusal::Equip {
            text: row.text.clone(),
            colour: row.colour,
        });
    }
    if wrong_slot {
        return Err(Refusal::Silent);
    }
    if context.requirement_failed || context.flagged("no_equip") {
        return Err(ItemCode::Requirements.into());
    }
    Ok(())
}

pub(crate) fn accepts(data: &Data<'_>, area: &Area<'_>, at: Place, inst: &ItemInst, plan: &Places) -> bool {
    if !area.has_place(data, at.1) {
        return false;
    }
    let context = data.context(
        inst,
        if area.kind == AreaKind::Storage {
            "storage"
        } else {
            "inventory"
        },
    );
    let condition = |source| item_condition(data, &context, source);
    condition(area.accept)
        && area
            .place_accept
            .get(usize::from(at.1))
            .is_none_or(|source| condition(source))
        && area.distinct.is_none_or(|column| {
            let value = context.value(column);
            plan.range((area.id, 0)..=(area.id, u16::MAX))
                .all(|(&other, item)| {
                    other == at || value.is_none() || data.context(item, context.name).value(column) != value
                })
        })
        && (area.kind != AreaKind::Storage || !context.flagged("no_store"))
}

pub(crate) fn item_condition(data: &Data<'_>, context: &impl Context, source: &str) -> bool {
    if source.is_empty() {
        return true;
    }
    if let Some(compiled) = data.profile.item_conditions().get(source) {
        return compiled.evaluate(context);
    }
    // Some profile rows and table cells are validated separately from the IWN rules.
    Condition::parse(source, |field| {
        if field == "flags" {
            Some(FieldKind::Flags)
        } else if matches!(context.value(field), Some(Value::Bool(_))) {
            Some(FieldKind::Bool)
        } else if context.value(field).is_some() || field.starts_with("player.") || field.starts_with("prop.")
        {
            Some(FieldKind::Value)
        } else {
            None
        }
    })
    .is_ok_and(|condition| condition.evaluate(context))
}

pub fn first_free(data: &Data<'_>, areas: &[Area<'_>], places: &Places, item: &ItemInst) -> Option<Place> {
    areas.iter().filter(|area| area.free_area()).find_map(|area| {
        (0..area.size)
            .map(|index| (area.id, index))
            .find(|at| !places.contains_key(at) && accepts(data, area, *at, item, places))
    })
}

pub(crate) fn stack_max(data: &Data<'_>, inst: &ItemInst) -> u32 {
    data.item(inst.item)
        .and_then(|view| view.get("stack_max"))
        .and_then(|v| v.as_u32())
        .unwrap_or(1)
}

pub(crate) fn same_item(a: &ItemInst, b: &ItemInst) -> bool {
    a.item == b.item && a.state == b.state && a.expires == b.expires
}

pub(crate) fn can_stack(a: &ItemInst, b: &ItemInst) -> bool {
    same_item(a, b) && a.durability == b.durability && a.props == b.props
}

/// Find one carried place that accepts the entire grant, preferring a matching stack.
pub(crate) fn grant_place(
    data: &Data<'_>,
    areas: &[Area<'_>],
    places: &Places,
    item: &ItemInst,
    merge: bool,
) -> Option<Place> {
    let max = stack_max(data, item);
    if item.count > max {
        return None;
    }
    if merge && max > 1 {
        for area in areas.iter().filter(|area| area.free_area()) {
            let stack = places
                .range((area.id, 0)..(area.id, area.size))
                .find(|&(&at, candidate)| {
                    can_stack(item, candidate)
                        && item.count <= max.saturating_sub(candidate.count)
                        && accepts(data, area, at, item, places)
                });
            if let Some((&at, _)) = stack {
                return Some(at);
            }
        }
    }
    first_free(data, areas, places, item)
}

fn place_displaced(
    data: &Data<'_>,
    areas: &[Area<'_>],
    plan: &mut Places,
    mut item: ItemInst,
) -> Result<(), ItemCode> {
    let max = stack_max(data, &item);
    if max > 1 {
        for area in areas.iter().filter(|area| area.free_area()) {
            for index in 0..area.size {
                let at = (area.id, index);
                let Some(other) = plan
                    .get(&at)
                    .filter(|other| can_stack(&item, other) && other.count < max)
                else {
                    continue;
                };
                if !accepts(data, area, at, &item, plan) {
                    continue;
                }
                let count = item.count.min(max - other.count);
                if let Some(other) = plan.get_mut(&at) {
                    other.count += count;
                }
                item.count -= count;
                if item.count == 0 {
                    return Ok(());
                }
            }
        }
    }
    let to = first_free(data, areas, plan, &item).ok_or(ItemCode::NoSpace)?;
    plan.insert(to, item);
    Ok(())
}

pub fn area_in_use(areas: &[Area<'_>], places: &Places, at: Place) -> bool {
    areas.iter().any(|area| {
        area.enabled_by == Some(at) && places.range((area.id, 0)..=(area.id, u16::MAX)).next().is_some()
    })
}

pub fn merge_on_move(data: &Data<'_>) -> bool {
    // TODO(engine #9, ISV-150): use the typed item-server options when available.
    data.profile.bool("inventory.merge_on_move").unwrap_or(true)
}

#[derive(Debug)]
pub struct MovePlan {
    pub to: Place,
    pub changes: Changes,
}

pub fn plan_move(data: &Data<'_>, copy: &Copy, from: Place, to: Place) -> Result<Option<MovePlan>, Refusal> {
    plan_move_count(data, copy, from, to, None)
}

pub(super) fn plan_move_count(
    data: &Data<'_>,
    copy: &Copy,
    from: Place,
    mut to: Place,
    count: Option<u32>,
) -> Result<Option<MovePlan>, Refusal> {
    if from == to {
        return Ok(None);
    }
    if copy.trade_phase == Some(TradePhase::Open) {
        return Err(ItemCode::Trading.into());
    }
    let old = &copy.slots;
    let item = old.get(&from).ok_or(ItemCode::Stale)?;
    let stack_matches = if count.is_some() { same_item } else { can_stack };
    let count = count.unwrap_or(item.count);
    if count == 0 || count > item.count {
        return Err(ItemCode::NotAllowed.into());
    }
    let areas = copy.areas(data);
    let area = |id| {
        areas
            .iter()
            .find(|area| area.id == id)
            .ok_or(ItemCode::NotAllowed)
    };
    let source = area(from.0)?;
    let dest = area(to.0)?;
    if !source.has_place(data, from.1) || !dest.has_place(data, to.1) {
        return Err(ItemCode::NotAllowed.into());
    }
    if source.locked_out || area_in_use(&areas, old, from) {
        return Err(ItemCode::NotAllowed.into());
    }
    if data.player.hp == 0 && !(source.free_area() && dest.free_area()) {
        return Err(ItemCode::Dead.into());
    }
    if (source.kind == AreaKind::Storage || dest.kind == AreaKind::Storage) && copy.storage.is_none() {
        return Err(ItemCode::WrongState.into());
    }
    if source.kind == AreaKind::Worn && dest.kind != AreaKind::Worn && old.contains_key(&to) {
        to = first_free(data, &areas, old, item).ok_or(ItemCode::NoSpace)?;
    }
    let dest = area(to.0)?;
    let code = can_move(data, old, item, from, to);
    if code != ItemCode::Ok {
        return Err(code.into());
    }

    let mut plan = old.clone();
    plan.remove(&from);
    let mut moved = item.clone();
    moved.count = count;
    let previous = plan.insert(to, moved);
    if count < item.count {
        if source.kind == AreaKind::Worn || dest.kind == AreaKind::Worn {
            return Err(ItemCode::NotAllowed.into());
        }
        let mut remainder = item.clone();
        remainder.count -= count;
        plan.insert(from, remainder);
    }
    let worn = source.kind == AreaKind::Worn;
    let equipping = dest.kind == AreaKind::Worn;
    if equipping && !worn {
        let blocks = slots(data, item, "blocks");
        let displaced: Vec<_> = plan
            .range((to.0, 0)..=(to.0, u16::MAX))
            .filter(|&(&at, other)| {
                at != to && (blocks.contains(&at.1) || slots(data, other, "blocks").contains(&to.1))
            })
            .map(|(&at, item)| (at, item.clone()))
            .collect();
        for (at, _) in &displaced {
            plan.remove(at);
        }
        for (index, (at, displaced)) in previous
            .into_iter()
            .map(|item| (to, item))
            .chain(displaced)
            .enumerate()
        {
            if dest.locked_out || area_in_use(&areas, old, at) {
                return Err(ItemCode::NotAllowed.into());
            }
            if index == 0 && source.free_area() && accepts(data, source, from, &displaced, &plan) {
                plan.insert(from, displaced);
            } else {
                place_displaced(data, &areas, &mut plan, displaced)?;
            }
        }
    } else if let Some(mut previous) = previous {
        let merge = !worn
            && !equipping
            && (from.0 != to.0 || merge_on_move(data))
            && stack_matches(item, &previous)
            && !(dest.kind == AreaKind::Storage && data.context(item, "storage").flagged("no_store_merge"));
        if merge {
            let count = count.min(stack_max(data, item).saturating_sub(previous.count));
            if count == 0 {
                return Err(ItemCode::StackLimit.into());
            }
            previous.count += count;
            plan.insert(to, previous);
            if count < item.count {
                let mut remainder = item.clone();
                remainder.count -= count;
                plan.insert(from, remainder);
            }
        } else {
            if count != item.count || dest.locked_out || area_in_use(&areas, old, to) {
                return Err(ItemCode::NotAllowed.into());
            }
            plan.insert(from, previous);
        }
    }

    let mut changes = Changes::new();
    for at in old.keys().chain(plan.keys()) {
        if old.get(at) != plan.get(at) {
            changes.insert(*at, plan.get(at).cloned());
        }
    }

    // The requested candidate gets the first row check, followed by the reverse leg, if worn.
    for at in [to, from] {
        if data.is_worn(at.0)
            && let Some(Some(inst)) = changes.get(&at)
        {
            check_equip(data, &plan, at, inst)?;
        }
    }
    let mut weight = i128::from(copy.weight);
    for (&at, replacement) in &changes {
        let area = area(at.0)?;
        if let Some(inst) = replacement
            && !accepts(data, area, at, inst, &plan)
        {
            return Err(ItemCode::NotAllowed.into());
        }
        if area.weight {
            let weight_at = |inst: &ItemInst| {
                let unit = data
                    .item(inst.item)
                    .and_then(|view| view.get("weight"))
                    .and_then(|v| v.as_u32())
                    .unwrap_or_default();
                i128::from(unit) * i128::from(inst.count)
            };
            weight += replacement.as_ref().map_or(0, weight_at) - old.get(&at).map_or(0, weight_at);
        }
    }
    if (source.kind == AreaKind::Storage || dest.kind == AreaKind::Storage)
        && weight > i128::from(copy.weight)
        && weight > i128::from(copy.capacity)
    {
        return Err(ItemCode::TooHeavy.into());
    }
    Ok(Some(MovePlan { to, changes }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeMap;

    use cs_formats::{
        strings::Catalog,
        table::{NoResolver, RowInput, Table, TableBuilder},
    };
    use cs_profile::{
        MANIFEST_ID, MemorySource,
        engine::{
            engine_tables,
            items::ItemProfile,
            items_ui::{Options, Rows},
            profile_schema,
        },
    };

    use super::*;
    use crate::items::core::Player;

    const WORN: u8 = 0;
    const RIGHT: u16 = 0;
    const LEFT: u16 = 1;
    const STR: u16 = 1;

    /// (id, slots, blocks, races, classes, level_min, level_max, strength need)
    type ItemRow = (
        u32,
        &'static [u8],
        &'static [u8],
        &'static [u16],
        &'static [u16],
        u16,
        u16,
        u8,
    );

    const ITEMS: &[ItemRow] = &[
        (1, &[0], &[], &[], &[], 0, 0, 0),
        (2, &[0], &[], &[2], &[], 0, 0, 0),
        (3, &[0], &[], &[1, 2], &[], 0, 0, 0),
        (4, &[0], &[], &[], &[5], 0, 0, 0),
        (5, &[0], &[], &[], &[1], 0, 0, 0),
        (6, &[0], &[], &[], &[], 11, 0, 0),
        (7, &[0], &[], &[], &[], 10, 0, 0),
        (8, &[0], &[], &[], &[], 0, 9, 0),
        (9, &[0], &[], &[], &[], 0, 10, 0),
        (10, &[0], &[], &[], &[], 0, 0, 26),
        (11, &[0], &[], &[], &[], 0, 0, 25),
        // A shield, a two-handed weapon whose `blocks` holds the left hand, and a left-hand bow blocking the right.
        (12, &[1], &[], &[], &[], 0, 0, 0),
        (13, &[0], &[1], &[], &[], 0, 0, 0),
        (14, &[1], &[0], &[], &[], 0, 0, 0),
    ];

    fn inst(item: u32) -> ItemInst {
        ItemInst {
            serial: u64::from(item),
            item,
            count: 1,
            durability: 0,
            state: 0,
            expires: None,
            props: Vec::new(),
        }
    }

    // T-ITM-05, client part (ITM-040, ITM-042): the client's default `can_equip` accepts and refuses for each
    // requirement (race, class, level_min, level_max, the `items.requirements` stats, an unknown item) and for
    // blocking in both directions: a worn item blocking the destination, and the item blocking a worn slot.
    #[test]
    fn t_itm_05_default_can_equip_checks_each_requirement_and_blocking_both_ways() {
        let definitions = engine_tables().unwrap();
        let mut items = TableBuilder::new(definitions.get("items").unwrap());
        for &(id, slots, blocks, races, classes, level_min, level_max, strength) in ITEMS {
            assert!(
                items.push_row(
                    RowInput::new(())
                        .with("id", id)
                        .with("name", "fixture.item")
                        .with("slots", slots.to_vec())
                        .with("blocks", blocks.to_vec())
                        .with("races", races.to_vec())
                        .with("classes", classes.to_vec())
                        .with("level_min", level_min)
                        .with("level_max", level_max)
                        .with("grade", strength)
                )
            );
        }
        let items = items.finish(&NoResolver).unwrap();
        let mut stats = TableBuilder::new(definitions.get("stats").unwrap());
        assert!(stats.push_row(RowInput::new(()).with("id", u32::from(STR)).with("key", "str")));
        let stats = stats.finish(&NoResolver).unwrap();
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='equip-test'\nversion='1.0.0'\nprofile_api='1.7'\n[parts]\nvalues=['items']",
            )
            .with("profile/items.toml", "requirements = { str = 'grade' }")
            .with("tables/items.cstbl", items.bytes())
            .with("tables/stats.cstbl", stats.bytes());
        let profile = ItemProfile::load(&source, &profile_schema().unwrap(), &definitions).unwrap();
        let tables = BTreeMap::from([
            (
                "items".to_owned(),
                profile.profile().tables().open("items", items.bytes()).unwrap(),
            ),
            ("stats".to_owned(), Table::from_bytes(stats.bytes()).unwrap()),
        ]);
        let player = Player {
            level: 10,
            race: 1,
            class: 1,
            hp: 1,
            stats: BTreeMap::from([(STR, 25)]),
            ..Player::default()
        };
        let rows = Rows::from_profile(profile.profile());
        let options = Options::from_profile(profile.profile());
        let catalog = Catalog::new("en").unwrap();
        let data = Data {
            profile: profile.profile(),
            item_profile: Some(&profile),
            tables: &tables,
            catalog: &catalog,
            language: "en",
            player: &player,
            rows: &rows,
            options: &options,
        };
        // The candidate equipment holds the item at its destination and `worn` at their places (ITM-040).
        let check = |item: u32, slot: u16, worn: &[(u16, u32)]| {
            let mut places: Places = worn.iter().map(|&(at, item)| ((WORN, at), inst(item))).collect();
            places.insert((WORN, slot), inst(item));
            can_equip(&data, &places, (WORN, slot), &inst(item))
        };
        for (item, allowed, why) in [
            (1, true, "no requirements"),
            (2, false, "race not listed"),
            (3, true, "race listed"),
            (4, false, "class not listed"),
            (5, true, "class listed"),
            (6, false, "below level_min"),
            (7, true, "at level_min"),
            (8, false, "above level_max"),
            (9, true, "at level_max"),
            (10, false, "strength below the need"),
            (11, true, "strength at the need"),
            (99, false, "unknown item"),
        ] {
            assert_eq!(check(item, RIGHT, &[]), allowed, "item {item}: {why}");
        }
        // Blocking from the worn side: the left-hand bow blocks the right hand.
        assert!(!check(1, RIGHT, &[(LEFT, 14)]));
        assert!(check(1, RIGHT, &[(LEFT, 12)]));
        // Blocking from the item's side: the two-handed weapon blocks a worn left hand.
        assert!(!check(13, RIGHT, &[(LEFT, 12)]));
        assert!(check(13, RIGHT, &[]));
        // A worn two-handed weapon keeps a shield out of the left hand.
        assert!(!check(12, LEFT, &[(RIGHT, 13)]));
    }
}
