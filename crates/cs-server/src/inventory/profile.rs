use std::collections::{BTreeMap, BTreeSet};

use cs_formats::table::{ColumnType, KeyRef, RowRef, ScalarType, Table, Value};
use cs_profile::engine::companion_tables::INVENTORY_AREAS;
use cs_profile::engine::items::{ITEM_VARIANTS, ITEMS};
use cs_profile::items::condition::{Condition, Context, FieldKind};
use cs_proto::{AreaSize, InventoryWeight};
use cs_storage::{InventorySlot, ItemInstance, ItemPlace, MAX_INVENTORY_PLACES};
use cs_world::items::{ItemCatalog, SlotRole};

use super::view::{InstanceView, ItemPlayer};
use super::{InventorySummary, ItemError, ItemOutcome, Places, column, initial_item, same_item};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AreaKind {
    Worn,
    Bag,
    Extra,
    Storage,
    Companion,
}

impl AreaKind {
    pub(crate) fn carried(self) -> bool {
        matches!(self, Self::Worn | Self::Bag | Self::Extra)
    }
}

#[derive(Debug)]
pub(crate) struct Area {
    pub(crate) kind: AreaKind,
    pub(crate) size: u16,
    #[allow(dead_code, reason = "metadata for later item requests")]
    pub(crate) pages: u8,
    pub(crate) weight: bool,
    pub(crate) destroy: bool,
    pub(crate) repair: bool,
    pub(crate) trade: bool,
    pub(crate) sell: bool,
    pub(crate) use_item: bool,
    pub(crate) locked_out: bool,
    enabled_by: Option<ItemPlace>,
    accept: Condition,
    place_accept: Vec<Condition>,
    distinct: Option<String>,
}

impl Area {
    fn default(kind: AreaKind, size: u16, pages: u8) -> Self {
        Self {
            kind,
            size,
            pages,
            weight: kind.carried(),
            destroy: true,
            repair: true,
            trade: true,
            sell: true,
            use_item: true,
            locked_out: false,
            enabled_by: None,
            accept: Condition::always(true),
            place_accept: Vec::new(),
            distinct: None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct InventoryProfile {
    pub(crate) catalog: ItemCatalog,
    pub(crate) areas: BTreeMap<u8, Area>,
    pub(crate) money_max: u64,
    pub(crate) default_capacity: u32,
    pub(crate) durability_notify_step: u8,
    pub(crate) durability_look_bands: Vec<u8>,
    pub(crate) custom_capacity: bool,
    pub(crate) custom_checks: bool,
    repair_cannot_when: Condition,
    pub(crate) duplicate_state: u8,
    pub(crate) log_days: u16,
    pub(crate) storage_account_scope: bool,
    pub(crate) npc_window_range: f64,
    pub(crate) trade_range: f64,
    pub(crate) trade_ask_interval: std::time::Duration,
    pub(crate) trade_answer_timeout: std::time::Duration,
    pub(crate) trade_max_items: usize,
    pub(crate) trade_change_clears_decision: bool,
    pub(crate) props: BTreeMap<u16, String>,
    pub(super) states: BTreeMap<u8, BTreeSet<String>>,
    state_keys: BTreeMap<String, u8>,
    pub(crate) currencies: BTreeMap<u8, u16>,
    pub(crate) services: super::services::Services,
    pub(super) merge_on_move: bool,
    pub(crate) sealed_items: BTreeSet<u32>,
    pub(super) bag_order: Vec<u8>,
    worn: u8,
}

fn uint<T: TryFrom<u64>>(value: Option<Value<'_>>) -> Option<T> {
    let Value::UInt(number) = value? else { return None };
    T::try_from(number).ok()
}

fn name(value: Option<Value<'_>>) -> Option<&str> {
    match value {
        Some(Value::Str(value) | Value::Enum { name: value, .. }) => Some(value),
        _ => None,
    }
}

fn id<T: TryFrom<u32>>(row: &RowRef<'_>) -> Option<T> {
    let KeyRef::U32(id) = row.key() else { return None };
    T::try_from(id).ok()
}

pub(crate) fn parse_condition(
    text: &str,
    profile: &cs_profile::Profile,
    props: &BTreeMap<u16, String>,
    stats: Option<&Table>,
) -> Result<Condition, cs_profile::items::condition::ParseError> {
    Condition::parse(text, |field| {
        let column = [ITEMS, ITEM_VARIANTS].into_iter().find_map(|table| {
            profile
                .tables()
                .schema(table)?
                .column(field)
                .map(|column| &column.ty)
        });
        column
            .map(|ty| match ty {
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
            })
            .or_else(|| {
                if field
                    .strip_prefix("player.mark.")
                    .is_some_and(|key| !key.is_empty())
                {
                    return Some(FieldKind::Bool);
                }
                if field.strip_prefix("check.").is_some_and(|key| !key.is_empty()) {
                    return Some(FieldKind::Number);
                }
                let property = field
                    .strip_prefix("prop.")
                    .is_some_and(|key| props.values().any(|value| value == key));
                let stat = field.strip_prefix("player.").is_some_and(|key| {
                    matches!(
                        key,
                        "level" | "race" | "class" | "nation" | "form" | "rank" | "title"
                    ) || stats.is_some_and(|table| table.rows().any(|row| name(row.get("key")) == Some(key)))
                });
                (property
                    || stat
                    || matches!(
                        field,
                        "number"
                            | "base"
                            | "variant"
                            | "count"
                            | "durability"
                            | "state"
                            | "familiar.level"
                            | "familiar.kind"
                            | "familiar.satiety"
                    ))
                .then_some(FieldKind::Value)
            })
    })
}

impl InventoryProfile {
    pub(crate) fn is_familiar_item(&self, item: u32) -> bool {
        self.catalog.resolve(item).is_some_and(|view| {
            matches!(
                view.get("familiar"),
                Some(cs_world::items::ItemValue::Enum { name: "familiar", .. })
            )
        })
    }

    pub(crate) fn load(
        catalog: ItemCatalog,
        tables: &BTreeMap<String, std::sync::Arc<Table>>,
    ) -> Result<Self, String> {
        let profile = catalog.profile().profile();
        let rows = |table: &str| tables.get(table).into_iter().flat_map(|table| table.rows());
        let props: BTreeMap<_, _> = rows("item_props")
            .filter_map(|row| Some((id::<u16>(&row)?, name(row.get("key"))?.to_owned())))
            .collect();
        let states: BTreeMap<_, _> = rows("item_states")
            .filter_map(|row| {
                let Value::Flags(flags) = row.get("flags")? else {
                    return None;
                };
                Some((id::<u8>(&row)?, flags.names().map(str::to_owned).collect()))
            })
            .collect();
        let state_keys = rows("item_states")
            .filter_map(|row| Some((name(row.get("key"))?.to_owned(), id::<u8>(&row)?)))
            .collect();
        let currencies: BTreeMap<_, _> = rows("currencies")
            .filter_map(|row| Some((id::<u8>(&row)?, uint::<u16>(row.get("stat"))?)))
            .collect();
        if props.len() > 64 || states.contains_key(&0) || currencies.keys().any(|id| !(1..=15).contains(id)) {
            return Err("item_props, item_states or currencies exceeds its inventory bounds".to_owned());
        }
        let parse_at = |text, location: &str| {
            parse_condition(text, profile, &props, tables.get("stats").map(AsRef::as_ref))
                .map_err(|err| format!("{location}: {err}"))
        };
        let mut keys = BTreeSet::new();
        let mut areas = BTreeMap::new();
        for row in rows(INVENTORY_AREAS) {
            let error =
                |column: &str| format!("tables/inventory_areas.cstbl row {} column {column}", row.key());
            let id = id::<u8>(&row).filter(|&id| id < 16).ok_or_else(|| error("id"))?;
            let key = name(row.get("key")).ok_or_else(|| error("key"))?;
            if !keys.insert(key) {
                return Err(error("key"));
            }
            let kind = match name(row.get("kind")) {
                Some("worn") => AreaKind::Worn,
                Some("bag") => AreaKind::Bag,
                Some("extra") => AreaKind::Extra,
                Some("storage") => AreaKind::Storage,
                Some("companion") => AreaKind::Companion,
                _ => return Err(error("kind")),
            };
            let size = uint::<u16>(row.get("size"))
                .filter(|&size| (1..=1024).contains(&size))
                .ok_or_else(|| error("size"))?;
            let pages = uint::<u8>(row.get("pages"))
                .filter(|&pages| (1..=32).contains(&pages) && size.is_multiple_of(u16::from(pages)))
                .ok_or_else(|| error("pages"))?;
            let mut area = Area::default(kind, size, pages);
            area.accept = parse_at(name(row.get("accept")).unwrap_or_default(), &error("accept"))?;
            if let Some(Value::List(conditions)) = row.get("place_accept") {
                area.place_accept = conditions
                    .into_iter()
                    .map(|value| parse_at(name(Some(value)).unwrap_or_default(), &error("place_accept")))
                    .collect::<Result<_, _>>()?;
            }
            area.distinct = name(row.get("distinct")).map(str::to_owned);
            if let Some(record) = row.get("enabled_by")
                && let Some(fields) = record.record_fields()
            {
                let fields: BTreeMap<_, _> = fields.collect();
                let area_id = uint(fields.get("area").map(|field| (*field).clone()))
                    .ok_or_else(|| error("enabled_by.area"))?;
                let index = uint(fields.get("index").map(|field| (*field).clone()))
                    .ok_or_else(|| error("enabled_by.index"))?;
                area.enabled_by = Some(ItemPlace { area: area_id, index });
            }
            area.weight = kind != AreaKind::Storage && row.get("weight") == Some(Value::Bool(true));
            area.destroy = row.get("destroy") == Some(Value::Bool(true));
            area.repair = row.get("repair") == Some(Value::Bool(true));
            area.trade = row.get("trade") == Some(Value::Bool(true));
            area.sell = row.get("sell") == Some(Value::Bool(true));
            area.use_item = row.get("use") == Some(Value::Bool(true));
            area.locked_out = row.get("locked_out") == Some(Value::Bool(true));
            areas.insert(id, area);
        }
        if !tables.contains_key(INVENTORY_AREAS) {
            areas.extend([
                (0, Area::default(AreaKind::Worn, 1, 1)),
                (1, Area::default(AreaKind::Bag, 32, 1)),
                (2, Area::default(AreaKind::Storage, 96, 4)),
            ]);
        }
        let mut worn = areas
            .iter()
            .filter_map(|(&id, area)| (area.kind == AreaKind::Worn).then_some(id));
        let Some(worn_id) = worn.next() else {
            return Err("inventory_areas requires one worn area".into());
        };
        if worn.next().is_some()
            || areas
                .values()
                .filter(|area| area.kind == AreaKind::Storage)
                .count()
                > 1
        {
            return Err("inventory_areas permits one worn area and at most one storage area".into());
        }
        if let Some(area) = areas.get_mut(&worn_id) {
            area.size = catalog.slots().iter().len() as u16;
        }
        if areas
            .values()
            .filter(|area| area.kind.carried())
            .map(|area| usize::from(area.size))
            .sum::<usize>()
            > MAX_INVENTORY_PLACES
        {
            return Err("tables/inventory_areas.cstbl: carried areas exceed 1024 places (ISV-151)".into());
        }
        for (&id, area) in &areas {
            let mut visited = BTreeSet::from([id]);
            let mut parent = area.enabled_by;
            if parent.is_some() && area.kind != AreaKind::Extra {
                return Err(format!(
                    "inventory area {id}: only an extra area may have enabled_by"
                ));
            }
            while let Some(place) = parent {
                let Some(enabler) = areas.get(&place.area).filter(|area| area.kind.carried()) else {
                    return Err(format!("inventory area {id}: enabling place must be carried"));
                };
                let exists = if enabler.kind == AreaKind::Worn {
                    u8::try_from(place.index)
                        .ok()
                        .is_some_and(|id| catalog.slots().get(id).is_some())
                } else {
                    place.index < enabler.size
                };
                if !exists || !visited.insert(place.area) {
                    return Err(format!("inventory area {id}: invalid or cyclic enabling place"));
                }
                parent = enabler.enabled_by;
            }
        }
        let bag_order = [AreaKind::Bag, AreaKind::Extra]
            .into_iter()
            .flat_map(|kind| {
                areas
                    .iter()
                    .filter_map(move |(&id, area)| (area.kind == kind).then_some(id))
            })
            .collect();
        let integer = |key| {
            profile
                .int(key)
                .and_then(|value| u64::try_from(value).ok())
                .unwrap_or_default()
        };
        let services = super::services::Services::load(&catalog, tables, &props, &states, &currencies)?;
        Ok(Self {
            sealed_items: profile
                .list("char_seal.sealed_items")
                .into_iter()
                .flatten()
                .filter_map(|value| {
                    let cs_profile::ProfileValue::Int(value) = value else {
                        return None;
                    };
                    u32::try_from(*value).ok()
                })
                .collect(),
            services,
            money_max: integer("inventory.money_max"),
            duplicate_state: integer("inventory.duplicate_state") as u8,
            default_capacity: integer("inventory.capacity") as u32,
            durability_notify_step: (integer("items.durability_notify_step") as u8).max(1),
            durability_look_bands: profile
                .list("items.durability_look_bands")
                .into_iter()
                .flatten()
                .filter_map(|v| match v {
                    cs_profile::ProfileValue::Int(value) => u8::try_from(*value).ok(),
                    _ => None,
                })
                .collect(),
            custom_capacity: profile.rule_bindings().contains_key("carry_capacity"),
            custom_checks: profile.rule_bindings().contains_key("item_check_values"),
            repair_cannot_when: parse_at(
                profile.str("repair.cannot_when").unwrap_or("false"),
                "repair.cannot_when",
            )?,
            log_days: integer("items.log_days") as u16,
            storage_account_scope: profile.str("storage.scope") != Some("character"),
            npc_window_range: profile.float("npc.window_range").unwrap_or(10.0),
            trade_range: profile.float("trade.range").unwrap_or(6.0),
            trade_ask_interval: std::time::Duration::from_secs_f64(
                profile.float("trade.ask_interval").unwrap_or(3.0),
            ),
            trade_answer_timeout: std::time::Duration::from_secs_f64(
                profile.float("trade.answer_timeout").unwrap_or(30.0),
            ),
            trade_max_items: profile.int("trade.max_items").unwrap_or(12) as usize,
            trade_change_clears_decision: profile.bool("trade.change_clears_decision").unwrap_or(true),
            merge_on_move: profile.bool("inventory.merge_on_move").unwrap_or(true),
            catalog,
            areas,
            props,
            states,
            state_keys,
            currencies,
            bag_order,
            worn: worn_id,
        })
    }

    /// ISV-023: the character's stats after paying `cost` in `currency`, with the stat that holds
    /// it and the amount taken. The currency must have a `currencies` row (`unavailable`), and
    /// the stat must cover the cost (`not_enough_money`).
    pub(crate) fn pay_currency(
        &self,
        currency: u8,
        stats: &[cs_storage::StatValue],
        cost: u64,
    ) -> Result<(u16, i32, Vec<cs_storage::StatValue>), cs_proto::ItemCode> {
        use cs_proto::ItemCode;
        let stat = *self.currencies.get(&currency).ok_or(ItemCode::Unavailable)?;
        let mut stats = stats.to_vec();
        let current = stats
            .iter_mut()
            .find(|value| value.id == stat)
            .ok_or(ItemCode::NotEnoughMoney)?;
        let cost = i32::try_from(cost).map_err(|_| ItemCode::NotEnoughMoney)?;
        current.value = current
            .value
            .checked_sub(cost)
            .filter(|value| *value >= 0)
            .ok_or(ItemCode::NotEnoughMoney)?;
        Ok((stat, cost, stats))
    }

    pub(crate) fn companion_area(&self) -> Option<u8> {
        self.areas
            .iter()
            .find_map(|(&id, area)| (area.kind == AreaKind::Companion).then_some(id))
    }

    /// ISV-070: the area a storage NPC opens, the lowest-numbered `storage` area.
    pub(crate) fn storage_area(&self) -> Option<u8> {
        self.areas
            .iter()
            .find_map(|(&id, area)| (area.kind == AreaKind::Storage).then_some(id))
    }

    /// ISV-070: whose storage a character opens: its account's in its world, or with
    /// `storage.scope = "character"` its own. `None` for an account scope and a character with no
    /// account (a sealed one).
    pub(crate) fn storage_owner(
        &self,
        world: cs_storage::WorldId,
        account: Option<cs_storage::AccountId>,
        character: cs_storage::CharId,
    ) -> Option<cs_storage::StorageOwner> {
        if self.storage_account_scope {
            Some(cs_storage::StorageOwner::Account(world, account?))
        } else {
            Some(cs_storage::StorageOwner::Character(character))
        }
    }

    pub(crate) fn empty_bag_place(
        &self,
        places: &Places,
        item: &ItemInstance,
        player: &ItemPlayer<'_>,
    ) -> Option<ItemPlace> {
        self.bag_order
            .iter()
            .flat_map(|&area| (0..self.size(area, places, false)).map(move |index| ItemPlace { area, index }))
            .find(|&place| !places.contains_key(&place) && self.accepts(place, item, places, player))
    }

    pub(super) fn stack_max(&self, view: cs_world::items::ItemView<'_>) -> u32 {
        if self.sealed_items.contains(&view.id()) {
            1
        } else {
            column(view, "stack_max").max(1)
        }
    }

    pub(crate) fn has_state(&self, state: u8) -> bool {
        state == 0 || self.states.contains_key(&state)
    }

    pub(crate) fn is_bag(&self, area: u8) -> bool {
        self.bag_order.contains(&area)
    }

    pub(crate) fn bag_free(&self, slots: &[InventorySlot]) -> u16 {
        let places = super::from_slots(slots);
        self.bag_order
            .iter()
            .map(|&area| {
                let size = self.size(area, &places, false);
                let first = ItemPlace { area, index: 0 };
                let end = ItemPlace { area, index: size };
                let occupied = places.range(first..end).count() as u16;
                size - occupied
            })
            .sum()
    }

    pub(crate) fn visible(&self, area: u8) -> bool {
        self.areas
            .get(&area)
            .is_some_and(|config| config.kind.carried() || config.kind == AreaKind::Companion)
    }

    pub(crate) fn worn(&self) -> u8 {
        self.worn
    }

    pub(crate) fn size(&self, area: u8, places: &Places, familiar: bool) -> u16 {
        let Some(area) = self.areas.get(&area) else {
            return 0;
        };
        if area.kind == AreaKind::Companion {
            return if familiar { area.size } else { 0 };
        }
        if let Some(place) = area.enabled_by {
            return places
                .get(&place)
                .filter(|_| self.exists(place, places, familiar))
                .and_then(|item| self.catalog.resolve(item.item))
                .map_or(0, |item| {
                    column(item, "capacity").min(u32::from(area.size)) as u16
                });
        }
        area.size
    }

    pub(crate) fn exists(&self, place: ItemPlace, places: &Places, familiar: bool) -> bool {
        match self.areas.get(&place.area).map(|area| area.kind) {
            Some(AreaKind::Worn) => u8::try_from(place.index)
                .ok()
                .is_some_and(|slot| self.catalog.slots().get(slot).is_some()),
            Some(_) => place.index < self.size(place.area, places, familiar),
            None => false,
        }
    }

    pub(crate) fn can_leave(&self, place: ItemPlace, places: &Places) -> bool {
        self.areas.get(&place.area).is_some_and(|area| !area.locked_out) && self.can_remove(place, places)
    }

    pub(crate) fn can_remove(&self, place: ItemPlace, places: &Places) -> bool {
        !self
            .areas
            .iter()
            .any(|(&id, area)| area.enabled_by == Some(place) && places.keys().any(|place| place.area == id))
    }

    pub(crate) fn service_conditions<'a>(
        &'a self,
        item: &'a ItemInstance,
        player: &'a ItemPlayer<'a>,
    ) -> Option<impl Context + 'a> {
        let mut ctx = InstanceView::new(self, self.catalog.resolve(item.item)?, item, player);
        if self.custom_checks {
            ctx.load_checks();
        }
        Some(ctx)
    }

    pub(crate) fn state_has_flag(&self, item: &ItemInstance, key: &str) -> bool {
        self.states
            .get(&item.state)
            .is_some_and(|flags| flags.contains(key))
    }

    pub(crate) fn accepts(
        &self,
        place: ItemPlace,
        item: &ItemInstance,
        places: &Places,
        player: &ItemPlayer<'_>,
    ) -> bool {
        let Some(area) = self.areas.get(&place.area) else {
            return false;
        };
        let Some(view) = self.catalog.resolve(item.item) else {
            return false;
        };
        let mut ctx = InstanceView::new(self, view, item, player);
        if self.custom_checks {
            ctx.load_checks();
        }
        if !area.accept.evaluate(&ctx)
            || area
                .place_accept
                .get(usize::from(place.index))
                .is_some_and(|condition| !condition.evaluate(&ctx))
        {
            return false;
        }
        if let Some(key) = &area.distinct {
            let Some(value) = ctx.value(key) else { return false };
            for (&other, item) in places {
                if other != place
                    && other.area == place.area
                    && let Some(view) = self.catalog.resolve(item.item)
                    && InstanceView::new(self, view, item, player).value(key) == Some(value.clone())
                {
                    return false;
                }
            }
        }
        true
    }

    pub(crate) fn has_flag(&self, item: &ItemInstance, key: &str) -> bool {
        self.states.get(&item.state).is_some_and(|flags| flags.contains(key))
            || self.catalog.resolve(item.item).is_some_and(|view| {
                matches!(view.get("flags"), Some(cs_world::items::ItemValue::Flags(flags)) if flags.contains(key))
            })
    }

    pub(crate) fn state_id(&self, state: &str) -> Option<u8> {
        if state == "normal" {
            return Some(0);
        }
        if let Ok(id) = state.parse() {
            return (id == 0 || self.states.contains_key(&id)).then_some(id);
        }
        self.state_keys.get(state).copied()
    }

    /// Returns the full plan. Serial reservations are consumed only after every placement fits.
    pub(crate) fn put(
        &self,
        before: &Places,
        template: &ItemInstance,
        count: u32,
        player: &ItemPlayer<'_>,
        reserve: impl FnOnce(usize) -> ItemOutcome<Vec<u64>>,
    ) -> ItemOutcome<Places> {
        self.plan_put(before, template, count, player, None)?
            .finish(reserve)
    }

    pub(crate) fn plan_put(
        &self,
        before: &Places,
        template: &ItemInstance,
        count: u32,
        player: &ItemPlayer<'_>,
        to: Option<ItemPlace>,
    ) -> ItemOutcome<PlacementPlan> {
        self.plan_put_matching(before, template, count, player, to, |_, item| {
            item.is_none_or(|item| same_item(item, template))
        })
    }

    pub(crate) fn plan_stall_put(
        &self,
        before: &Places,
        template: &ItemInstance,
        count: u32,
        player: &ItemPlayer<'_>,
        to: Option<ItemPlace>,
        locked: impl Fn(ItemPlace) -> bool,
    ) -> ItemOutcome<PlacementPlan> {
        self.plan_put_matching(before, template, count, player, to, |place, item| {
            !locked(place)
                && item.is_none_or(|item| {
                    same_item(item, template)
                        && item.durability == template.durability
                        && item.props.len() == template.props.len()
                        && item.props.iter().all(|prop| template.props.contains(prop))
                })
        })
    }

    fn plan_put_matching(
        &self,
        before: &Places,
        template: &ItemInstance,
        count: u32,
        player: &ItemPlayer<'_>,
        to: Option<ItemPlace>,
        accepts: impl Fn(ItemPlace, Option<&ItemInstance>) -> bool,
    ) -> ItemOutcome<PlacementPlan> {
        let view = self.catalog.resolve(template.item).ok_or(ItemError::NotAllowed)?;
        let max = self.stack_max(view);
        if count == 0
            || template.props.len() > cs_storage::MAX_ITEM_PROPERTIES
            || template.durability > column(view, "durability_max")
            || (template.state != 0 && !self.states.contains_key(&template.state))
            || template.props.iter().enumerate().any(|(index, prop)| {
                !self.props.contains_key(&prop.id)
                    || template.props.iter().take(index).any(|other| other.id == prop.id)
            })
        {
            return Err(ItemError::NotAllowed);
        }
        let (places, created) = match to {
            Some(at) => {
                if !self.is_bag(at.area) || !self.exists(at, before, false) || !accepts(at, before.get(&at)) {
                    return Err(ItemError::Space);
                }
                let mut item = before.get(&at).unwrap_or(template).clone();
                let previous_count = before.get(&at).map_or(0, |old| old.count);
                item.count = previous_count
                    .checked_add(count)
                    .filter(|n| *n <= max)
                    .ok_or(ItemError::Space)?;
                if !self.accepts(at, &item, before, player) {
                    return Err(ItemError::Space);
                }
                let mut places = before.clone();
                places.insert(at, item);
                (places, (previous_count == 0).then_some(at).into_iter().collect())
            }
            None => self.place_items(
                before,
                template,
                count,
                max,
                player,
                PlacementDestination {
                    storage: None,
                    accepts,
                },
            )?,
        };
        Ok(PlacementPlan { places, created })
    }

    pub(crate) fn plan_mall_put(
        &self,
        before: &Places,
        template: &ItemInstance,
        count: u32,
        player: &ItemPlayer<'_>,
        storage: Option<u8>,
        locked: impl Fn(ItemPlace) -> bool,
    ) -> ItemOutcome<PlacementPlan> {
        let view = self.catalog.resolve(template.item).ok_or(ItemError::NotAllowed)?;
        let max = column(view, "stack_max").max(1);
        let (places, created) = self.place_items(
            before,
            template,
            count,
            max,
            player,
            PlacementDestination {
                storage,
                accepts: |place, item: Option<&ItemInstance>| {
                    (storage.is_some() || !locked(place))
                        && item.is_none_or(|item| {
                            same_item(item, template)
                                && item.durability == template.durability
                                && item.props == template.props
                        })
                },
            },
        )?;
        Ok(PlacementPlan { places, created })
    }

    pub(crate) fn matches_condition(
        &self,
        condition: &Condition,
        item: &ItemInstance,
        player: &ItemPlayer<'_>,
    ) -> bool {
        let Some(view) = self.catalog.resolve(item.item) else {
            return true;
        };
        let mut context = InstanceView::new(self, view, item, player);
        if self.custom_checks {
            context.load_checks();
        }
        condition.evaluate(&context)
    }

    pub(crate) fn repair_forbidden(&self, item: &ItemInstance, player: &ItemPlayer<'_>) -> bool {
        let Some(view) = self.catalog.resolve(item.item) else {
            return true;
        };
        let mut context = InstanceView::new(self, view, item, player);
        if self.custom_checks {
            context.load_checks();
        }
        self.repair_cannot_when.evaluate(&context)
    }

    /// Rehomes an existing item while preserving its serial if any units remain unmerged.
    pub(crate) fn put_displaced(
        &self,
        before: &Places,
        item: &ItemInstance,
        player: &ItemPlayer<'_>,
    ) -> ItemOutcome<Places> {
        let view = self.catalog.resolve(item.item).ok_or(ItemError::NotAllowed)?;
        let max = self.stack_max(view);
        if item.count > max {
            return Err(ItemError::Space);
        }
        self.place_items(
            before,
            item,
            item.count,
            max,
            player,
            PlacementDestination {
                storage: None,
                accepts: |_, old: Option<&ItemInstance>| old.is_none_or(|old| same_item(old, item)),
            },
        )
        .map(|(places, _)| places)
    }

    fn place_items(
        &self,
        before: &Places,
        template: &ItemInstance,
        count: u32,
        max: u32,
        player: &ItemPlayer<'_>,
        destination: PlacementDestination<impl Fn(ItemPlace, Option<&ItemInstance>) -> bool>,
    ) -> ItemOutcome<(Places, Vec<ItemPlace>)> {
        let PlacementDestination { storage, accepts } = destination;
        let areas = if storage.is_some() {
            storage.as_slice()
        } else {
            &self.bag_order
        };
        let mut places = before.clone();
        let mut left = count;
        let mut created = Vec::new();
        for merge in [true, false] {
            if merge && storage.is_some() && self.has_flag(template, "no_store_merge") {
                continue;
            }
            for &area in areas {
                for index in 0..self.size(area, &places, false) {
                    if left == 0 {
                        break;
                    }
                    let place = ItemPlace { area, index };
                    let old = places.get(&place);
                    if !accepts(place, old) {
                        continue;
                    }
                    let (mut candidate, existing) = match old {
                        Some(item) if merge => (item.clone(), item.count),
                        None if !merge => (template.clone(), 0),
                        _ => continue,
                    };
                    let add = left.min(max.saturating_sub(existing));
                    candidate.count = existing + add;
                    if add == 0 || !self.accepts(place, &candidate, &places, player) {
                        continue;
                    }
                    if !merge {
                        created.push(place);
                    }
                    places.insert(place, candidate);
                    left -= add;
                }
            }
        }
        if left != 0 {
            return Err(ItemError::Space);
        }
        Ok((places, created))
    }

    pub(crate) fn weight(&self, places: &Places, familiar: bool) -> u64 {
        places
            .iter()
            .filter(|(place, _)| {
                self.areas.get(&place.area).is_some_and(|area| area.weight)
                    && self.exists(**place, places, familiar)
            })
            .filter_map(|(_, item)| {
                Some(u64::from(column(self.catalog.resolve(item.item)?, "weight")) * u64::from(item.count))
            })
            .fold(0, u64::saturating_add)
    }

    pub(crate) fn summary(&self, slots: &[InventorySlot], money: u64, capacity: u32) -> InventorySummary {
        self.summary_with_companion(slots, money, capacity, false)
    }

    pub(crate) fn summary_with_companion(
        &self,
        slots: &[InventorySlot],
        money: u64,
        capacity: u32,
        open: bool,
    ) -> InventorySummary {
        let places = super::from_slots(slots);
        InventorySummary {
            money,
            weight: InventoryWeight {
                weight: u32::try_from(self.weight(&places, open)).unwrap_or(u32::MAX),
                capacity,
            },
            areas: self
                .areas
                .keys()
                .map(|&area| AreaSize {
                    area,
                    size: self.size(area, &places, open),
                })
                .collect(),
        }
    }

    pub(crate) fn starting_equipment(
        &self,
        creation: &cs_profile::engine::front::CreationRow,
        now: u64,
    ) -> Vec<InventorySlot> {
        use cs_profile::engine::items::START_EQUIPMENT;
        let profile = self.catalog.profile().profile();
        let start_equipment = "characters.start_equipment";
        let mode = if matches!(profile.origin(start_equipment), Some(cs_profile::Origin::File(_))) {
            profile.str(start_equipment)
        } else {
            profile.str(START_EQUIPMENT)
        };
        if mode == Some("none") {
            return Vec::new();
        }
        self.catalog
            .slots()
            .iter()
            .filter_map(|slot| {
                let number = match slot.role {
                    SlotRole::RightHand => creation.right_hand,
                    SlotRole::LeftHand => creation.left_hand,
                    SlotRole::Body => {
                        let part = slot.part_slot.as_deref()?;
                        let index = profile.list("looks.part_slots")?.iter().position(
                            |key| matches!(key, cs_profile::ProfileValue::Str(key) if key == part),
                        )?;
                        *creation.parts.get(index)?
                    }
                    _ => return None,
                };
                Some(InventorySlot {
                    place: ItemPlace {
                        area: self.worn,
                        index: slot.id.into(),
                    },
                    item: initial_item(self.catalog.resolve(number)?, now),
                })
            })
            .collect()
    }
}

struct PlacementDestination<F> {
    storage: Option<u8>,
    accepts: F,
}

/// A checked placement whose newly created places still need world serials.
pub(crate) struct PlacementPlan {
    pub(crate) places: Places,
    created: Vec<ItemPlace>,
}

impl PlacementPlan {
    pub(crate) fn moves_whole_into_empty(&self, count: u32) -> bool {
        let [place] = self.created.as_slice() else {
            return false;
        };
        self.places.get(place).is_some_and(|item| item.count == count)
    }

    pub(crate) fn finish(
        mut self,
        reserve: impl FnOnce(usize) -> ItemOutcome<Vec<u64>>,
    ) -> ItemOutcome<Places> {
        let serials = reserve(self.created.len())?;
        if serials.len() != self.created.len() {
            return Err(ItemError::Other);
        }
        for (place, serial) in self.created.into_iter().zip(serials) {
            self.places.get_mut(&place).ok_or(ItemError::Other)?.serial = serial;
        }
        Ok(self.places)
    }
}
