use cs_proto::ItemCode;
use cs_script::{Value, View};
use cs_storage::{ItemInstance, ItemPlace};

use super::{
    AreaKind, InventoryProfile, ItemError, ItemOutcome, ItemPlayer, Places, check_weight, into_slots,
    same_item, take,
};
use crate::zone::rules::{item_rule, item_rule_code};

pub(crate) struct MoveRequest {
    pub(crate) from: ItemPlace,
    pub(crate) to: ItemPlace,
    pub(crate) serial: u64,
    pub(crate) count: u32,
    /// Capacity is supplied by the owner of an open storage session.
    pub(crate) storage_capacity: Option<u32>,
}

impl InventoryProfile {
    pub(crate) fn has(&self, places: &Places, number: u32, count: u32) -> bool {
        self.holds(places, number, count, false)
    }

    /// SKS-088: a familiar cast's item, counted in the familiar places, then ISV-034's carried places.
    pub(crate) fn familiar_has(&self, places: &Places, number: u32, count: u32) -> bool {
        self.holds(places, number, count, true)
    }

    fn holds(&self, places: &Places, number: u32, count: u32, familiar: bool) -> bool {
        self.payable_items(places, number, familiar)
            .map(|(_, item)| u64::from(item.count))
            .sum::<u64>()
            >= u64::from(count)
    }

    /// SKS-110 `carried_counts`: item number → total held in the places ISV-034 consumes from.
    pub(crate) fn carried_counts(&self, places: &Places) -> std::collections::BTreeMap<String, Value> {
        let mut counts = std::collections::BTreeMap::new();
        for (_, item) in self.carried_places(places) {
            *counts.entry(item.item).or_insert(0i64) += i64::from(item.count);
        }
        counts
            .into_iter()
            .filter(|&(id, count)| id != 0 && count > 0)
            .map(|(id, count)| (id.to_string(), Value::Int(count)))
            .collect()
    }

    /// Plan skill and script consumption in bag order, then worn-slot order.
    pub(crate) fn take_number(
        &self,
        before: &Places,
        number: u32,
        count: u32,
    ) -> ItemOutcome<(Places, Vec<ItemInstance>)> {
        self.plan_take(before, number, count, false)
    }

    /// SKS-088: plan a familiar cast's consumption from the familiar places first, then as [`Self::take_number`].
    pub(crate) fn familiar_take_number(
        &self,
        before: &Places,
        number: u32,
        count: u32,
    ) -> ItemOutcome<(Places, Vec<ItemInstance>)> {
        self.plan_take(before, number, count, true)
    }

    fn plan_take(
        &self,
        before: &Places,
        number: u32,
        mut count: u32,
        familiar: bool,
    ) -> ItemOutcome<(Places, Vec<ItemInstance>)> {
        if !self.holds(before, number, count, familiar) {
            return Err(ItemError::Refused(ItemCode::Unavailable));
        }
        let mut planned = before.clone();
        let mut removed = Vec::new();
        for (place, item) in self.payable_items(before, number, familiar) {
            if count == 0 {
                break;
            }
            let units = count.min(item.count);
            if units == item.count && !self.can_remove(place, &planned) {
                return Err(ItemError::NotAllowed);
            }
            removed.push(take(&mut planned, place, item.serial, units)?);
            count -= units;
        }
        Ok((planned, removed))
    }

    /// The places holding `number` that pay for it, in order: with `familiar`, the familiar places
    /// (SKS-088, FMS-090) first, then ISV-034's carried places.
    fn payable_items<'a>(
        &'a self,
        places: &'a Places,
        number: u32,
        familiar: bool,
    ) -> impl Iterator<Item = (ItemPlace, &'a ItemInstance)> {
        let companion = self.companion_area().filter(|_| familiar);
        self.existing_places(companion, places, true)
            .chain(self.carried_places(places))
            .filter(move |(_, item)| item.item == number)
    }

    /// ISV-034's places in consumption order: the bag areas in bag order, then the worn area.
    /// `has`, `take_number` and `carried_counts` all count through here so they cannot disagree.
    fn carried_places<'a>(
        &'a self,
        places: &'a Places,
    ) -> impl Iterator<Item = (ItemPlace, &'a ItemInstance)> {
        self.existing_places(self.bag_order.iter().copied().chain([self.worn()]), places, false)
    }

    /// The held places of `areas`, area by area, lowest index first, keeping only places that exist
    /// (an index below the area's size, a worn equipment slot); `familiar` is whether the familiar is summoned.
    fn existing_places<'a>(
        &'a self,
        areas: impl IntoIterator<Item = u8> + 'a,
        places: &'a Places,
        familiar: bool,
    ) -> impl Iterator<Item = (ItemPlace, &'a ItemInstance)> {
        areas.into_iter().flat_map(move |area| {
            places
                .range(
                    ItemPlace { area, index: 0 }..=ItemPlace {
                        area,
                        index: u16::MAX,
                    },
                )
                .filter(move |(place, _)| self.exists(**place, places, familiar))
                .map(|(&place, item)| (place, item))
        })
    }

    pub(crate) fn move_place(
        &self,
        before: &Places,
        request: &MoveRequest,
        player: &ItemPlayer<'_>,
        reserve: impl FnOnce() -> ItemOutcome<u64>,
    ) -> ItemOutcome<Places> {
        self.plan_move(before, request, player, reserve, false)
    }

    fn plan_move(
        &self,
        before: &Places,
        request: &MoveRequest,
        player: &ItemPlayer<'_>,
        reserve: impl FnOnce() -> ItemOutcome<u64>,
        skip_equip_rule: bool,
    ) -> ItemOutcome<Places> {
        let MoveRequest {
            from,
            to,
            serial,
            count,
            storage_capacity,
        } = *request;
        let moving = before
            .get(&from)
            .filter(|item| item.serial == serial)
            .ok_or(ItemError::Stale)?;
        if !self.exists(from, before, player.has_summoned_familiar())
            || !self.exists(to, before, player.has_summoned_familiar())
        {
            return Err(ItemError::Stale);
        }
        let count = requested_count(moving, count)?;
        if from == to {
            return Ok(before.clone());
        }
        let view = self.catalog.resolve(moving.item).ok_or(ItemError::NotAllowed)?;
        let code = item_rule_code(
            item_rule(
                player.rules,
                "can_move",
                &[
                    player.rule_view.clone(),
                    self.item_view(view, moving),
                    position(from),
                    position(to),
                ],
            )
            .as_ref(),
        );
        if code != ItemCode::Ok {
            return Err(ItemError::Refused(code));
        }

        let storage = [from, to].into_iter().any(|place| self.is_storage(place));
        if storage && storage_capacity.is_none() {
            return Err(ItemError::WrongState);
        }
        self.check_transfer(before, from, to, moving)?;
        let other = before.get(&to);
        let into_worn = to.area == self.worn();
        let out_of_worn = from.area == self.worn();
        let mut planned = before.clone();
        let mut split = false;

        if into_worn || out_of_worn {
            if count != moving.count {
                return Err(if into_worn {
                    ItemError::Requirements
                } else {
                    ItemError::NotAllowed
                });
            }
            planned.remove(&from);
            planned.insert(to, moving.clone());
            if into_worn && !out_of_worn {
                planned = self.place_equipment(before, to, Some(from), moving, player, skip_equip_rule)?;
            } else {
                if let Some(other) = other {
                    self.check_transfer(before, to, from, other)?;
                    planned.insert(from, other.clone());
                }
                let worn = [from, to]
                    .into_iter()
                    .filter(|place| place.area == self.worn())
                    .collect::<Vec<_>>();
                self.check_equipment(
                    &planned,
                    &worn,
                    player,
                    if into_worn {
                        ItemError::Requirements
                    } else {
                        ItemError::Space
                    },
                    skip_equip_rule,
                )?;
                self.check_destination(from, &planned, player)?;
                self.check_destination(to, &planned, player)?;
            }
        } else {
            if let Some(other) = other {
                if same_item(moving, other)
                    && (from.area != to.area || self.merge_on_move)
                    && !(self.is_storage(to) && self.has_flag(moving, "no_store_merge"))
                {
                    let space = self.stack_max(view).saturating_sub(other.count);
                    let moved = count.min(space);
                    if moved == 0 {
                        return Ok(planned);
                    }
                    take(&mut planned, from, serial, moved)?;
                    if let Some(target) = planned.get_mut(&to) {
                        target.count += moved;
                    }
                } else {
                    if count != moving.count {
                        return Err(ItemError::NotAllowed);
                    }
                    self.check_transfer(before, to, from, other)?;
                    planned.insert(from, other.clone());
                    planned.insert(to, moving.clone());
                }
            } else {
                let moved = take(&mut planned, from, serial, count)?;
                split = count < moving.count;
                planned.insert(to, moved);
            }
            if other.is_some_and(|old| planned.get(&from).is_some_and(|item| item.serial == old.serial)) {
                self.check_destination(from, &planned, player)?;
            }
            self.check_destination(to, &planned, player)?;
        }

        if storage {
            // A storage-to-carried leg can also be the return leg of a swap.
            let withdraw = self.is_storage(from) && self.visible(to.area)
                || self.is_storage(to)
                    && self.visible(from.area)
                    && other.is_some_and(|other| {
                        planned.get(&from).is_some_and(|item| item.serial == other.serial)
                    });
            if withdraw {
                check_weight(
                    self.weight(&planned, player.has_summoned_familiar()),
                    storage_capacity.ok_or(ItemError::WrongState)?,
                )?;
            }
        }
        if split {
            planned.get_mut(&to).ok_or(ItemError::Other)?.serial = reserve()?;
        }
        Ok(planned)
    }

    pub(crate) fn gm_equip(
        &self,
        before: &Places,
        to: ItemPlace,
        number: u32,
        player: &ItemPlayer<'_>,
        skip_equip_rule: bool,
        create: impl FnOnce() -> ItemOutcome<ItemInstance>,
    ) -> ItemOutcome<(Places, Option<ItemInstance>)> {
        if !self.exists(to, before, false) {
            return Err(ItemError::Stale);
        }
        if number == 0 {
            let Some(item) = before.get(&to) else {
                return Ok((before.clone(), None));
            };
            if !self.can_leave(to, before) {
                return Err(ItemError::NotAllowed);
            }
            let mut planned = before.clone();
            planned.remove(&to);
            return Ok((self.put_displaced(&planned, item, player)?, None));
        }
        if before.get(&to).is_some_and(|item| item.item == number) {
            return Ok((before.clone(), None));
        }
        if let Some((from, item)) = self.payable_items(before, number, false).next() {
            let request = MoveRequest {
                from,
                to,
                serial: item.serial,
                count: 0,
                storage_capacity: None,
            };
            let planned = self.plan_move(
                before,
                &request,
                player,
                || Err(ItemError::Other),
                skip_equip_rule,
            )?;
            return Ok((planned, None));
        }
        let item = create()?;
        let planned = self.place_equipment(before, to, None, &item, player, skip_equip_rule)?;
        Ok((planned, Some(item)))
    }

    fn place_equipment(
        &self,
        before: &Places,
        to: ItemPlace,
        from: Option<ItemPlace>,
        moving: &ItemInstance,
        player: &ItemPlayer<'_>,
        skip_equip_rule: bool,
    ) -> ItemOutcome<Places> {
        let mut planned = before.clone();
        if let Some(from) = from {
            planned.remove(&from);
        }
        planned.insert(to, moving.clone());
        let mut displaced = before
            .get(&to)
            .map(|item| (to, item))
            .into_iter()
            .collect::<Vec<_>>();
        displaced.extend(before.iter().filter_map(|(&place, item)| {
            (place.area == to.area
                && place != to
                && (self.blocks(moving, place.index) || self.blocks(item, to.index)))
            .then_some((place, item))
        }));
        for &(place, _) in &displaced {
            if !self.can_leave(place, before) {
                return Err(ItemError::NotAllowed);
            }
            if place != to {
                planned.remove(&place);
            }
        }
        self.check_equipment(&planned, &[to], player, ItemError::Requirements, skip_equip_rule)?;
        self.check_destination(to, &planned, player)?;
        for (index, (_, item)) in displaced.into_iter().enumerate() {
            if let Some(from) = from.filter(|from| {
                index == 0
                    && self.is_bag(from.area)
                    && self.exists(*from, &planned, false)
                    && self.accepts(*from, item, &planned, player)
            }) {
                planned.insert(from, item.clone());
            } else {
                planned = self.put_displaced(&planned, item, player)?;
            }
        }
        Ok(planned)
    }

    fn check_transfer(
        &self,
        before: &Places,
        from: ItemPlace,
        to: ItemPlace,
        item: &ItemInstance,
    ) -> ItemOutcome<()> {
        if !self.can_leave(from, before) || (self.is_storage(to) && self.has_flag(item, "no_store")) {
            return Err(ItemError::NotAllowed);
        }
        Ok(())
    }

    pub(crate) fn is_storage(&self, place: ItemPlace) -> bool {
        self.areas
            .get(&place.area)
            .is_some_and(|area| area.kind == AreaKind::Storage)
    }

    fn check_destination(
        &self,
        place: ItemPlace,
        planned: &Places,
        player: &ItemPlayer<'_>,
    ) -> ItemOutcome<()> {
        if let Some(item) = planned.get(&place)
            && (!self.exists(place, planned, player.has_summoned_familiar())
                || !self.accepts(place, item, planned, player))
        {
            return Err(ItemError::NotAllowed);
        }
        Ok(())
    }

    fn blocks(&self, item: &ItemInstance, slot: u16) -> bool {
        self.catalog.resolve(item.item).is_some_and(|view| {
            matches!(view.get("blocks"), Some(cs_world::items::ItemValue::List(slots))
                if slots.contains(&cs_formats::table::Value::UInt(slot.into())))
        })
    }

    fn check_equipment(
        &self,
        planned: &Places,
        candidates: &[ItemPlace],
        player: &ItemPlayer<'_>,
        refusal: ItemError,
        skip_equip_rule: bool,
    ) -> ItemOutcome<()> {
        let worn = planned
            .iter()
            .filter(|(place, _)| place.area == self.worn())
            .collect::<Vec<_>>();
        for &(place, item) in &worn {
            if worn
                .iter()
                .any(|(other, _)| *other != place && self.blocks(item, other.index))
            {
                return Err(refusal);
            }
        }
        let equipment = self.equipment(&into_slots(planned.clone()));
        let character = match &player.rule_view {
            Value::View(view) => Value::View(View::new(
                view.fields()
                    .filter(|(key, _)| *key != "equipment")
                    .map(|(key, value)| (key, value.clone()))
                    .chain([("equipment", Value::Map(equipment))]),
            )),
            other => other.clone(),
        };
        for &place in candidates {
            let Some(item) = planned.get(&place) else { continue };
            let view = self.catalog.resolve(item.item).ok_or(refusal)?;
            let args = [
                character.clone(),
                self.item_view(view, item),
                Value::Int(place.index.into()),
            ];
            if self.has_flag(item, "no_equip")
                || (!skip_equip_rule
                    && !matches!(
                        item_rule(player.rules, "can_equip", &args).unwrap_or_else(|| {
                            crate::zone::rules::default_can_equip(
                                &args,
                                self.catalog.profile().requirements(),
                            )
                        }),
                        Value::Bool(true)
                    ))
            {
                return Err(refusal);
            }
        }
        Ok(())
    }
}

pub(crate) fn requested_count(item: &ItemInstance, count: u32) -> ItemOutcome<u32> {
    if count > item.count {
        return Err(ItemError::Stale);
    }
    Ok(if count == 0 { item.count } else { count })
}

fn position(place: ItemPlace) -> Value {
    Value::record([
        ("area", Value::Int(place.area.into())),
        ("index", Value::Int(place.index.into())),
    ])
}
