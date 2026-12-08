//! Local skill requirements and the SKS-110 client rule inputs used by the window.

use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
};

use cs_formats::table::{RowRef, Value as Cell};
use cs_script::{MAX_SAFE_INTEGER, ScriptHost, Value, View};
use cs_world::{
    entities::{Entity, SocialClan},
    items::ItemValue,
    movement::Mode,
};

use super::{Copy, Data, SkillWindow, allows, boolean, empty, flag, includes, key, name, number, unsigned};
use crate::{
    front::screens::world::WorldPlayer,
    items::{core::Place, moves::AreaKind},
    session::messages::{ItemInst, StatusEntry, state_bits as state},
};

pub(crate) struct Context<'a, 'data> {
    pub data: &'a Data<'data>,
    pub inventory: &'a Copy,
    pub player: &'a WorldPlayer,
    pub own: Option<&'a Entity>,
    pub scripts: Option<&'a Mutex<ScriptHost>>,
    pub gm: u8,
    pub selected_buddy: Option<u32>,
    inputs: OnceCell<Value>,
    carried: OnceCell<BTreeMap<u32, u64>>,
}

impl<'a, 'data> Context<'a, 'data> {
    pub fn new(
        data: &'a Data<'data>,
        inventory: &'a Copy,
        player: &'a WorldPlayer,
        own: Option<&'a Entity>,
        scripts: Option<&'a Mutex<ScriptHost>>,
        gm: u8,
        selected_buddy: Option<u32>,
    ) -> Self {
        Self {
            data,
            inventory,
            player,
            own,
            scripts,
            gm,
            selected_buddy,
            inputs: OnceCell::new(),
            carried: OnceCell::new(),
        }
    }

    fn scripted<const N: usize>(
        &self,
        rule: &str,
        inputs: impl FnOnce() -> Option<[Value; N]>,
    ) -> Option<Value> {
        let mut host = self.scripts?.lock().ok()?;
        if !host.is_scripted(rule) || host.is_disabled(rule) {
            return None;
        }
        match host.call(rule, &inputs()?) {
            Ok(output) => (host.consecutive_failures(rule) == 0).then_some(output),
            Err(error) => {
                tracing::debug!(%error, "client skill rule could not run");
                None
            }
        }
    }

    pub(crate) fn quest_reward_amount(
        &self,
        window: &SkillWindow,
        kind: &str,
        code: i64,
        records: Value,
    ) -> Option<u64> {
        let output = self.scripted("quest_reward_amount", || {
            let current = self.inputs(window);
            let fields = [
                "name",
                "race",
                "class",
                "level",
                "stats",
                "equipment",
                "zone",
                "hp",
                "statuses",
                "base_stats",
                "skill_pages",
                "form",
                "states",
                "in_party",
                "party_leader",
            ];
            let fields = fields
                .into_iter()
                .filter_map(|key| Some((key, current.field(key)?)));
            let character = Value::View(View::new(fields.chain([("quest_events", records)])));
            Some([character, Value::enum_name(kind), Value::Int(code)])
        })?;
        u64::try_from(output.field("amount")?.as_int()?).ok()
    }

    pub(crate) fn mail_postage(&self, window: &SkillWindow, money: u64, has_item: bool) -> Option<u64> {
        let output = self.scripted("mail_postage", || {
            let current = self.inputs(window);
            let fields = [
                "name",
                "race",
                "class",
                "level",
                "stats",
                "equipment",
                "zone",
                "hp",
                "statuses",
                "base_stats",
                "skill_pages",
                "quest_events",
                "form",
                "states",
                "in_party",
                "party_leader",
            ]
            .into_iter()
            .filter_map(|key| Some((key, current.field(key)?)));
            Some([
                Value::View(View::new(fields)),
                Value::Int(i64::try_from(money).ok()?),
                Value::Bool(has_item),
            ])
        })?;
        u64::try_from(output.field("postage")?.as_int()?).ok()
    }

    pub fn with_skill(&self, rule: &str, window: &SkillWindow, skill: RowRef<'_>) -> Option<Value> {
        self.scripted(rule, || Some([self.inputs(window).clone(), skill_view(skill)]))
    }

    pub fn known(&self, window: &SkillWindow, skill: RowRef<'_>) -> bool {
        self.with_skill("skill_known", window, skill)
            .and_then(|output| output.as_bool())
            .unwrap_or_else(|| {
                let page = number(skill, "page").unwrap_or_default();
                let available = u8::try_from(page)
                    .ok()
                    .filter(|&page| page != 0)
                    .map_or(window.level, |page| window.point_count(page));
                allows(skill, "classes", u32::from(window.class))
                    && u32::from(available) >= number(skill, "required").unwrap_or_default()
                    && number(skill, "quest").is_none_or(|quest| self.quest_done(window, quest))
            })
    }

    fn quest_done(&self, window: &SkillWindow, quest: u32) -> bool {
        self.scripted("quest_done", || {
            Some([self.inputs(window).clone(), Value::Int(quest.into())])
        })
        .and_then(|output| output.as_bool())
        .unwrap_or_else(|| window.quests.contains(&quest))
    }

    pub fn light(&self, window: &SkillWindow, skill: RowRef<'_>) -> bool {
        let state = self.state();
        let held = |wanted| {
            window.statuses.values().any(|entry| {
            self.status(*entry).is_some_and(|status| {
                matches!(status.get("states"), Some(Cell::Flags(flags)) if flags.names().any(|name| name == wanted))
            })
        })
        };
        let needs_weapon = boolean(skill, "weapon_any") || !empty(skill, "weapon");
        if state & state::STUNNED != 0
            || held("stunned")
            || ((state & state::SILENCED != 0 || held("silenced")) && !flag(skill, "usable_silenced"))
            || (needs_weapon && held("disarmed"))
            || !allows(skill, "zones", u32::from(self.player.zone))
        {
            return false;
        }

        let form = window.form;
        let form_allows = if empty(skill, "forms") {
            form.is_none() || (!boolean(skill, "no_form") && !listed(form, self.data))
        } else {
            let form = form.unwrap_or(0);
            crate::skills::listed_forms_allow(
                form != 0 && includes(skill, "forms", form),
                form,
                boolean(skill, "no_form"),
            )
        };
        if !form_allows || (needs_weapon && !self.weapon_matches(form, skill)) {
            return false;
        }
        let cost = self.cost(window, skill);
        let character = &self.player.character;
        let hp = self.data.player.hp;
        let has = |item, count| self.counts().get(&item).copied().unwrap_or_default() >= count;
        character.mp >= cost.mp
            && (cost.hp == 0 || hp > cost.hp)
            && cost.item.is_none_or(|item| has(item, u64::from(cost.count)))
            && number(skill, "require_item").is_none_or(|item| has(item, 1))
    }

    pub(super) fn cost(&self, window: &SkillWindow, skill: RowRef<'_>) -> Cost {
        if let Some(Value::Record(fields)) = self.with_skill("skill_cost", window, skill) {
            let number = |name| u32::try_from(fields.get(name)?.as_int()?).ok();
            if let Some(((mp, hp), count)) = number("mp").zip(number("hp")).zip(number("item_count")) {
                return Cost {
                    mp,
                    hp,
                    item: number("item"),
                    count,
                };
            }
        }
        Cost {
            mp: number(skill, "mp_cost").unwrap_or_default(),
            hp: number(skill, "hp_cost").unwrap_or_default(),
            item: number(skill, "item"),
            count: number(skill, "item_count").unwrap_or(1),
        }
    }

    pub fn timing(&self, window: &SkillWindow, skill: RowRef<'_>, field: &str) -> f64 {
        if let Some(output) = self.with_skill("skill_timing", window, skill)
            && let Some(value) = output.field(field).and_then(|value| value.as_real())
        {
            return value;
        }
        let base = real(skill.get(field)).unwrap_or_default();
        if field != "cast_time" || base == 0.0 {
            return base;
        }
        let speed = window
            .statuses
            .values()
            .flat_map(|entry| self.status_mods(*entry))
            .filter_map(|value| {
                let fields: BTreeMap<_, _> = value.record_fields()?.collect();
                (**fields.get("value")? == Cell::Str("cast_speed")).then_some(())?;
                Some(f64::from(unsigned(fields.get("percent")?)?) / 100.0)
            })
            .product::<f64>();
        (base / speed).clamp(0.05, 60.0)
    }

    fn state(&self) -> u32 {
        self.own
            .map_or(self.player.character.flags, |entity| entity.state)
    }

    fn status(&self, entry: StatusEntry) -> Option<RowRef<'_>> {
        status_row(self.data, entry)
    }

    fn status_mods(&self, entry: StatusEntry) -> Vec<Cell<'_>> {
        status_mods(self.data, entry)
    }

    fn worn(&self) -> impl Iterator<Item = (RowRef<'_>, u32, Option<&ItemInst>)> {
        worn(self.data, self.inventory, move |slot| {
            // EnterWorld and EntityLooks provide equipment before the first inventory snapshot.
            if !self.inventory.areas.is_empty() {
                None
            } else if let Some(own) = self.own {
                outfit_item(own, slot)
            } else {
                self.player
                    .character
                    .summary
                    .equipment
                    .iter()
                    .find_map(|item| (u16::from(item.slot) == slot).then_some(item.item))
            }
        })
    }

    fn weapon_matches(&self, form: Option<u32>, skill: RowRef<'_>) -> bool {
        let form_hands = form
            .and_then(|form| self.data.tables.get("forms")?.get(form))
            .filter(|row| !boolean(*row, "keep_animations"))
            .map(|row| (number(row, "right_hand"), number(row, "left_hand")))
            .filter(|(right, left)| right.is_some() || left.is_some());
        let (right, left) = form_hands.unwrap_or_else(|| {
            let mut right = None;
            let mut left = None;
            for (slot, item, _) in self.worn() {
                match name(slot, "role") {
                    Some("right_hand") => right = Some(item),
                    Some("left_hand") => left = Some(item),
                    _ => {}
                }
            }
            (right, left)
        });
        if boolean(skill, "weapon_any") && right.is_none() && left.is_none() {
            return false;
        }
        let hands = match name(skill, "weapon_hand") {
            Some("right") => [right, None],
            Some("left") => [left, None],
            Some("left_first") => [left.or(right), None],
            _ => [right, left],
        };
        empty(skill, "weapon")
            || hands.into_iter().flatten().any(|item| {
                self.data
                    .item(item)
                    .and_then(|view| view.get("kind")?.as_u32())
                    .is_some_and(|kind| includes(skill, "weapon", kind))
            })
    }

    fn counts(&self) -> &BTreeMap<u32, u64> {
        self.carried
            .get_or_init(|| carried_counts(self.data, self.inventory))
    }

    fn inputs(&self, window: &SkillWindow) -> &Value {
        self.inputs.get_or_init(|| {
            let character = &self.player.character;
            let state = self.state();
            let stats = super::stat_values(self.data);
            let position = self.player.position;
            Value::View(View::new([
                ("id", Value::Int(self.own.map_or(0, |entity| entity.id).into())),
                ("name", Value::str(&character.summary.name)),
                ("kind", Value::enum_name("player")),
                ("level", Value::Int(window.level.into())),
                ("nation", Value::Int(self.data.player.nation.into())),
                ("race", Value::Int(self.data.player.race.into())),
                ("class", Value::Int(window.class.into())),
                ("hp", Value::Int(self.data.player.hp.into())),
                ("hp_max", Value::Int(character.hp_max.max(1).into())),
                ("mp", Value::Int(character.mp.into())),
                ("mp_max", Value::Int(character.mp_max.into())),
                ("zone", Value::Int(self.player.zone.into())),
                ("position", self::position(position)),
                ("gm", Value::Int(self.gm.into())),
                ("protected", Value::Bool(state & state::PROTECTED != 0)),
                ("posture", posture(state, self.own.is_some_and(moving))),
                ("stats", Value::map(stats)),
                ("base_stats", base_stats(window.free_points())),
                ("base_values", Value::map(std::iter::empty::<(&str, Value)>())),
                ("equipment", equipment(self.data, self.worn())),
                ("form", optional(window.form)),
                ("states", states(self.data, window.statuses.values(), state)),
                ("statuses", statuses(self.data, window.statuses.values())),
                ("in_party", Value::Bool(state & state::IN_PARTY != 0)),
                ("party_leader", Value::Bool(state & state::PARTY_LEADER != 0)),
                (
                    "skill_pages",
                    skill_pages((1..=15).map(|page| (page, window.point_count(page)))),
                ),
                ("quest_events", quest_events(&window.quests)),
                ("clan", clan(self.own.and_then(entity_clan))),
                ("carried_counts", counts_value(self.counts())),
                ("selected_buddy", optional(self.selected_buddy)),
            ]))
        })
    }
}

pub(super) struct Cost {
    pub mp: u32,
    pub hp: u32,
    pub item: Option<u32>,
    pub count: u32,
}

pub(crate) fn optional(value: Option<u32>) -> Value {
    value.map_or(Value::Nil, |id| Value::Int(id.into()))
}

pub(super) fn real(cell: Option<Cell<'_>>) -> Option<f64> {
    match cell? {
        Cell::F32(value) => Some(value.into()),
        Cell::F64(value) => Some(value),
        _ => None,
    }
}

/// A table cell as a rule value, as the server converts one: an integer beyond ±2^53 has no rule value (ARCH-055),
/// and neither has a record or list holding one, so a view leaves that column out.
pub(crate) fn script_value(cell: Cell<'_>) -> Option<Value> {
    if let Some(fields) = cell.record_fields() {
        return Some(Value::record(
            fields
                .map(|(name, value)| Some((name, script_value(value.clone())?)))
                .collect::<Option<Vec<_>>>()?,
        ));
    }
    let int = |value: i64| {
        (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER)
            .contains(&value)
            .then_some(Value::Int(value))
    };
    Some(match cell {
        Cell::Null => Value::Nil,
        Cell::Bool(value) => Value::Bool(value),
        Cell::Int(value) => int(value)?,
        Cell::UInt(value) => int(i64::try_from(value).ok()?)?,
        Cell::F32(value) => Value::Real(value.into()),
        Cell::F64(value) => Value::Real(value),
        Cell::Str(value) | Cell::Text(value) | Cell::Asset(value) => Value::str(value),
        Cell::Enum { name, .. } => Value::enum_name(name),
        Cell::Flags(flags) => Value::Flags(flags.names().map(str::to_owned).collect()),
        Cell::List(items) => Value::List(items.into_iter().map(script_value).collect::<Option<_>>()?),
    })
}

/// The skill view of SKS-110's rules: every column of the skill's row by name (`id` is the key column), as the
/// server's. The use check, the skill window and the hotbar all pass this one.
pub(crate) fn skill_view(row: RowRef<'_>) -> Value {
    Value::View(View::new(row.table().schema().columns().iter().filter_map(
        |column| Some((column.name.as_str(), script_value(row.get(&column.name)?)?)),
    )))
}

pub(crate) fn item_field(value: ItemValue<'_>) -> Option<Value> {
    let cell = match value {
        ItemValue::Null => Cell::Null,
        ItemValue::Bool(value) => Cell::Bool(value),
        ItemValue::Int(value) => Cell::Int(value),
        ItemValue::UInt(value) => Cell::UInt(value),
        ItemValue::F32(value) => Cell::F32(value),
        ItemValue::F64(value) => Cell::F64(value),
        ItemValue::Str(value) => Cell::Str(value),
        ItemValue::Text(value) => Cell::Text(value),
        ItemValue::Asset(value) => Cell::Asset(value),
        ItemValue::Enum { index, name } => Cell::Enum { index, name },
        ItemValue::Flags(flags) => return Some(Value::Flags(flags.names().map(str::to_owned).collect())),
        ItemValue::List(values) => Cell::List(values),
    };
    script_value(cell)
}

pub(super) fn listed(form: Option<u32>, data: &Data<'_>) -> bool {
    form.and_then(|id| data.tables.get("forms")?.get(id))
        .is_some_and(|row| name(row, "skill_mode") == Some("listed"))
}

// WLD-110 character-view fields for SKS-110's shared rules, built alike by the skill window and the hotbar.

/// The worn slots of `equipment_slots` with the item in each: the local inventory's worn area, else
/// `fallback` by slot index.
pub(crate) fn worn<'a>(
    data: &'a Data<'_>,
    inventory: &'a Copy,
    fallback: impl Fn(u16) -> Option<u32> + 'a,
) -> impl Iterator<Item = (RowRef<'a>, u32, Option<&'a ItemInst>)> + 'a {
    let area = inventory
        .areas(data)
        .into_iter()
        .find(|area| area.kind == AreaKind::Worn)
        .map(|area| area.id);
    data.tables
        .get("equipment_slots")
        .into_iter()
        .flat_map(|table| table.rows())
        .filter_map(move |row| {
            let slot = u16::try_from(key(row)?).ok()?;
            let inst = area.and_then(|area| inventory.slots.get(&(area, slot)));
            let item = inst.map(|item| item.item).or_else(|| fallback(slot))?;
            Some((row, item, inst))
        })
}

/// `worn`'s fallback from an entity's EntityLooks outfit: the item in equipment slot `slot`.
pub(crate) fn outfit_item(entity: &Entity, slot: u16) -> Option<u32> {
    entity
        .outfit
        .equipment
        .iter()
        .find_map(|&(index, item)| (u16::from(index) == slot).then_some(item))
}

/// `equipment`: slot key → item view (ITM-027) with the instance's `count`, `durability`, `state` and `props`.
pub(crate) fn equipment<'a>(
    data: &'a Data<'_>,
    worn: impl Iterator<Item = (RowRef<'a>, u32, Option<&'a ItemInst>)>,
) -> Value {
    Value::map(worn.filter_map(|(slot, item, inst)| {
        let view = data.item(item)?;
        let columns = view
            .columns()
            .filter_map(|(name, value)| Some((name, item_field(value)?)));
        let instance = inst.into_iter().flat_map(|inst| {
            let props = inst.props.iter().filter_map(|prop| {
                let row = data.tables.get("item_props")?.get(u32::from(prop.id))?;
                Some((name(row, "key")?, Value::Int(prop.value.into())))
            });
            [
                ("count", Value::Int(inst.count.into())),
                ("durability", Value::Int(inst.durability.into())),
                ("state", Value::Int(inst.state.into())),
                ("props", Value::map(props)),
            ]
        });
        let fields = columns.chain([("id", Value::Int(item.into()))]).chain(instance);
        Some((name(slot, "key")?, Value::View(View::new(fields))))
    }))
}

/// ISV-034's carried places, in its order: the bag areas, the extra areas, then the worn area. Only places that
/// exist count (`Area::has_place`: an index below a bag or extra area's size, a worn index naming an equipment
/// slot), as the server's consumption counts them. Every client count of carried items reads this.
pub(crate) fn carried<'a>(data: &Data<'_>, inventory: &'a Copy) -> impl Iterator<Item = &'a ItemInst> {
    carried_places(data, inventory).map(|(_, _, item)| item)
}

/// `carried` with each item's place and its area's kind, for the client paths that act on a place or leave the
/// worn area out (IWN-091, IWN-093, HUD-171 read the carried non-worn places: `items::hotkey::carried`).
pub(crate) fn carried_places<'a>(
    data: &Data<'_>,
    inventory: &'a Copy,
) -> impl Iterator<Item = (AreaKind, Place, &'a ItemInst)> {
    let mut areas = inventory.areas(data);
    let order = |kind: AreaKind| match kind {
        AreaKind::Bag => Some(0),
        AreaKind::Extra => Some(1),
        AreaKind::Worn => Some(2),
        _ => None,
    };
    areas.retain(|area| order(area.kind).is_some());
    areas.sort_by_key(|area| (order(area.kind), area.id));
    areas.into_iter().flat_map(move |area| {
        let kind = area.kind;
        inventory
            .slots
            .range((area.id, 0)..=(area.id, u16::MAX))
            .filter(move |&(&(_, index), _)| area.has_place(data, index))
            .map(move |(&at, item)| (kind, at, item))
    })
}

/// ISV-034 totals by item number over the carried places.
pub(crate) fn carried_counts(data: &Data<'_>, inventory: &Copy) -> BTreeMap<u32, u64> {
    let mut counts = BTreeMap::new();
    for item in carried(data, inventory) {
        *counts.entry(item.item).or_default() += u64::from(item.count);
    }
    counts
}

/// `posture` (WLD-110): `sitting` by the state bit, else `moving` while the displayed movement runs, else
/// `standing`, in the server's order.
pub(crate) fn posture(state: u32, moving: bool) -> Value {
    Value::enum_name(if state & state::SITTING != 0 {
        "sitting"
    } else if moving {
        "moving"
    } else {
        "standing"
    })
}

/// Whether `entity` moves: its displayed movement, which for the own entity is the local mover's (`place_own`).
pub(crate) fn moving(entity: &Entity) -> bool {
    entity.motion.displayed.movement != Mode::Stopped
}

/// `carried_counts`: item number → total count, missing items 0 (SKS-110). The profile declares item numbers and
/// counts from 1, so an empty place's item is left out as missing.
pub(crate) fn counts_value(counts: &BTreeMap<u32, u64>) -> Value {
    Value::map(
        counts
            .iter()
            .filter(|&(&item, &count)| item != 0 && count != 0)
            .map(|(item, count)| (item.to_string(), Value::Int(*count as i64))),
    )
}

/// `clan` (WLD-110): `{ id, duty, tier, grade, alliance }` of the player's clan, or nil without one, the record
/// the server's entity views give. The use check, the skill window and the hotbar read it from the entity's
/// social tag (`entity_clan`).
pub(crate) fn clan(clan: Option<&SocialClan>) -> Value {
    clan.map_or(Value::Nil, |clan| {
        Value::record([
            ("id", Value::Int(clan.id.into())),
            ("duty", Value::Int(clan.duty.into())),
            ("tier", Value::Int(clan.tier.into())),
            ("grade", Value::Int(clan.grade.into())),
            ("alliance", Value::Int(clan.alliance.into())),
        ])
    })
}

/// The clan of `entity`'s social tag (CSS-080), the source of `clan`.
pub(crate) fn entity_clan(entity: &Entity) -> Option<&SocialClan> {
    entity.social.as_ref()?.clan.as_ref()
}

/// `position`: `[x, y, z]`, the list the server's entity views give.
pub(crate) fn position(position: [f32; 3]) -> Value {
    Value::List(position.map(|v| Value::Real(v.into())).to_vec())
}

/// `skill_pages`: SKS-021 points by page. The profile keys pages 1–15; a page without points is left out, as a
/// missing entry counts as zero.
pub(crate) fn skill_pages(pages: impl IntoIterator<Item = (u8, u16)>) -> Value {
    Value::map(
        pages
            .into_iter()
            .filter(|&(page, points)| (1..=15).contains(&page) && points != 0)
            .map(|(page, points)| (page.to_string(), Value::Int(points.into()))),
    )
}

/// `base_stats` with WLD-094's pools. The client has no stored stat values and no free stat pool.
pub(crate) fn base_stats(free_skill_points: u16) -> Value {
    Value::View(View::new([
        ("free_stat_points", Value::Int(0)),
        ("free_skill_points", Value::Int(free_skill_points.into())),
    ]))
}

/// `quest_events`: the local journal's completed quests.
pub(crate) fn quest_events(quests: &BTreeSet<u32>) -> Value {
    Value::map(
        quests
            .iter()
            .map(|quest| (quest.to_string(), Value::enum_name("done"))),
    )
}

pub(crate) fn status_row<'a>(data: &'a Data<'_>, entry: StatusEntry) -> Option<RowRef<'a>> {
    data.tables.get("statuses")?.get(u32::from(entry.status))
}

pub(crate) fn status_mods<'a>(data: &'a Data<'_>, entry: StatusEntry) -> Vec<Cell<'a>> {
    let Some((skill, table)) = entry.skill.zip(data.tables.get("skill_effects")) else {
        return Vec::new();
    };
    let index = table.find_prefix(&[cs_formats::table::KeyPart::U32(skill)]);
    index
        .filter_map(|index| table.row(index))
        .find_map(|row| match row.get("mods") {
            Some(Cell::List(mods)) if number(row, "status") == Some(u32::from(entry.status)) => Some(mods),
            _ => None,
        })
        .unwrap_or_default()
}

/// `statuses`: the active instances (SKS-057).
pub(crate) fn statuses<'e>(data: &Data<'_>, entries: impl IntoIterator<Item = &'e StatusEntry>) -> Value {
    Value::List(
        entries
            .into_iter()
            .filter_map(|&entry| {
                Some(Value::record([
                    ("status", Value::str(name(status_row(data, entry)?, "key")?)),
                    ("skill", optional(entry.skill)),
                    (
                        "mods",
                        Value::List(
                            status_mods(data, entry)
                                .into_iter()
                                .filter_map(script_value)
                                .collect(),
                        ),
                    ),
                    ("beneficial", Value::Bool(entry.beneficial)),
                    (
                        "remaining",
                        entry
                            .remaining
                            .map_or(Value::Nil, |time| Value::Real(time.into())),
                    ),
                ]))
            })
            .collect(),
    )
}

/// `states`: the SKS-058 flags of the held statuses and of the state bits, `hidden` mirroring `stealth`.
pub(crate) fn states<'e>(
    data: &Data<'_>,
    entries: impl IntoIterator<Item = &'e StatusEntry>,
    state: u32,
) -> Value {
    Value::Flags(
        entries
            .into_iter()
            .filter_map(|&entry| status_row(data, entry))
            .flat_map(|row| match row.get("states") {
                Some(Cell::Flags(flags)) => flags.names().map(str::to_owned).collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .chain(
                [
                    ("stunned", state::STUNNED),
                    ("silenced", state::SILENCED),
                    ("rooted", state::ROOTED),
                    ("stealth", state::HIDDEN),
                ]
                .into_iter()
                .filter(|(_, bit)| state & bit != 0)
                .map(|(name, _)| name.to_owned()),
            )
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use cs_formats::table::Value as Cell;
    use cs_script::{
        DefaultRule, HostOptions, MAX_SAFE_INTEGER, RuleSignature, ScriptHost, Side, Value, ValueType,
    };

    use super::script_value;

    // ARCH-055 (Q-1626): a row or view leaves out a cell holding an integer beyond ±2^53, so the rule reads `nil`
    // for it and the call goes on (the list and view cases: `skc_101_use_check_and_skill_window_rules_see_the_same_view`).
    // A direct input beyond ±2^53 still fails the call, which then gives the rule's default.
    #[test]
    fn arch_055_cells_beyond_2_pow_53_are_left_out_and_direct_inputs_fail_the_call()
    -> Result<(), Box<dyn std::error::Error>> {
        let limit = MAX_SAFE_INTEGER.unsigned_abs();
        assert_eq!(
            script_value(Cell::UInt(limit)),
            Some(Value::Int(MAX_SAFE_INTEGER))
        );
        assert_eq!(script_value(Cell::UInt(limit + 1)), None);
        assert_eq!(script_value(Cell::UInt(u64::MAX)), None);
        assert_eq!(
            script_value(Cell::Int(-MAX_SAFE_INTEGER)),
            Some(Value::Int(-MAX_SAFE_INTEGER))
        );
        assert_eq!(script_value(Cell::Int(-MAX_SAFE_INTEGER - 1)), None);

        let echo = RuleSignature::new(
            "echo",
            &[("x", ValueType::int())],
            ValueType::int(),
            DefaultRule::constant(Value::Int(-1)),
        )
        .client_side();
        let mut host = ScriptHost::load(
            &[("echo.luau", "return { echo = function(x) return x end }")],
            vec![echo],
            HostOptions::default().with_side(Side::Client),
        )?;
        assert_eq!(
            host.call("echo", &[Value::Int(MAX_SAFE_INTEGER)])?,
            Value::Int(MAX_SAFE_INTEGER)
        );
        assert_eq!(
            host.call("echo", &[Value::Int(MAX_SAFE_INTEGER + 1)])?,
            Value::Int(-1)
        );
        assert_eq!(
            host.call("echo", &[Value::Int(-MAX_SAFE_INTEGER - 1)])?,
            Value::Int(-1)
        );
        Ok(())
    }
}
