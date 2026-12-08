use std::collections::{BTreeMap, BTreeSet};

use cs_proto::{
    EntityId, InventoryReason, ItemCode, ItemDrop, LootCloseReason, LootNotice, LootOpen, LootTake, Role,
    ServerMessage,
};
use cs_script::Value;
use cs_storage::{CharId, ItemInstance, ItemLogKind, ItemParty, ItemPlace};
use tracing::warn;

use crate::inventory::{ItemError, ItemOutcome, Places, check_weight, credit_reward, from_slots, log, take};
use crate::login::now;

use super::super::{Resident, Zone, inventory::capacity};
use super::{Bundle, Owner, distance, party};

pub(crate) enum Request {
    Drop(ItemDrop),
    Open(LootOpen),
    Take(LootTake),
}

impl Zone {
    pub(in crate::zone) async fn ground_request(&mut self, character: CharId, request: Request) {
        self.refresh_party_claims();
        let Some(player) = self.resident_in_zone(character) else {
            tracing::debug!(%character, "ignored ground item request after leaving the zone");
            return;
        };
        let entity = player.spawn.id;
        let (seq, result) = match request {
            Request::Open(request) => {
                self.open_loot(entity, request.bundle);
                return;
            }
            Request::Drop(request) => {
                let detail = self
                    .residents
                    .get(&entity)
                    .filter(|player| player.alive())
                    .and_then(|player| {
                        let item = player.character.state.inventory.iter().find(|slot| {
                            slot.place.area == request.at.area
                                && slot.place.index == request.at.index
                                && slot.item.serial == request.serial
                        })?;
                        crate::inventory::check_familiar(Some(&player.familiar), &item.item).err()
                    });
                if let Some(detail) = detail {
                    self.send_item_result(entity, request.seq, ItemCode::NotAllowed, Some(detail));
                    return;
                }
                (request.seq, self.drop_item(entity, request).await)
            }
            Request::Take(request) => (request.seq, self.take_loot(entity, request, false).await),
        };
        self.send_item_result(entity, seq, result.err().unwrap_or(ItemCode::Ok), None);
    }

    async fn drop_item(&mut self, entity: EntityId, request: ItemDrop) -> Result<(), ItemCode> {
        let player = self.residents.get(&entity).ok_or(ItemCode::Stale)?;
        let profile = &self.simulation.inventory;
        let mut places = from_slots(&player.character.state.inventory);
        let place = ItemPlace {
            area: request.at.area,
            index: request.at.index,
        };
        let instance = places
            .get(&place)
            .filter(|item| item.serial == request.serial)
            .filter(|_| profile.exists(place, &places, false) && profile.visible(place.area))
            .ok_or(ItemCode::Stale)?;
        if !player.alive() {
            return Err(ItemCode::Dead);
        }
        if player.inventory.trading() {
            return Err(ItemCode::Trading);
        }
        if player.inventory.transfer_pending || player.inventory.locked_places.contains(&place) {
            return Err(ItemCode::Busy);
        }
        let count = if request.count == 0 {
            instance.count
        } else {
            request.count
        };
        if count > instance.count {
            return Err(ItemCode::Stale);
        }
        let settings = &self.simulation.ground;
        let split = count < instance.count;
        if !settings.player_drop
            || split && profile.is_familiar_item(instance.item)
            || profile.areas.get(&place.area).is_some_and(|area| area.locked_out)
            || (!split && !profile.can_leave(place, &places))
            || profile.has_flag(instance, "no_drop")
            || profile.has_flag(instance, "no_trade")
        {
            return Err(ItemCode::NotAllowed);
        }

        let evict = self.ground.room_for_bundle()?;
        let mut item = take(&mut places, place, request.serial, count)?;
        if split {
            item.serial = self
                .reserve_ground_serials(1)?
                .into_iter()
                .next()
                .ok_or(ItemCode::Other)?;
        }
        let id = self
            .population
            .allocate_entities(1)
            .and_then(|mut ids| ids.next())
            .ok_or(ItemCode::Other)?;
        let mut row = log(
            &player.character,
            ItemLogKind::Drop,
            Some(item.clone()),
            0,
            false,
            now(),
        );
        row.to = Some(ItemParty::Bundle(id));
        row.related_serial = split.then_some(request.serial);
        let mut familiar = player.familiar.records.get(&item.serial).cloned();
        let money = player.character.state.money;
        let active = self.active_familiar(entity).filter(|&id| {
            self.live_record(id)
                .is_some_and(|record| record.serial == request.serial)
        });
        if let Some(id) = active {
            familiar = self
                .save_companion_dismissal(id, cs_proto::CompanionGoneReason::Unequipped)
                .await
                .map_err(|_| ItemCode::Other)?;
        }
        let player = self.residents.get(&entity).ok_or(ItemCode::Stale)?;
        let settings = &self.simulation.ground;
        let lifetime = familiar
            .as_ref()
            .and(item.expires)
            .map_or(settings.lifetime, |expires| {
                settings.lifetime.min(
                    u32::try_from(expires.saturating_sub(u64::try_from(now()).unwrap_or_default()))
                        .unwrap_or(u32::MAX),
                )
            });
        let bundle = Bundle {
            id,
            position: player.spawn.position,
            corpse: None,
            owner: (settings.drop_owner_time != 0).then_some(Owner::Character(player.character.id)),
            claim_until: (settings.drop_owner_time != 0)
                .then(|| self.bundle_deadline(settings.drop_owner_time)),
            expires: self.bundle_deadline(lifetime),
            entries: BTreeMap::from([(0, item)]),
            familiar,
            money: 0,
        };
        if let Some(record) = &bundle.familiar {
            let revision = self
                .persist_familiar_holdings(entity, &places, money, vec![row], None)
                .await?;
            if let Some(id) = active {
                self.publish_companion_dismissal(id, cs_proto::CompanionGoneReason::Unequipped, None);
            }
            if let Some(player) = self.residents.get_mut(&entity) {
                player.character.state.item_revision = revision;
                player.familiar.records.remove(&record.serial);
            }
            for message in
                super::super::familiars::record_messages(std::iter::empty(), false, &[record.serial])
            {
                self.send_companion(entity, message);
            }
        } else if self.simulation.storage.append_item_log(vec![row]).is_err() {
            return Err(ItemCode::Other);
        }
        self.apply_ground_inventory(entity, Some(places), None, InventoryReason::Drop);
        self.add_bundle(bundle, evict);
        Ok(())
    }

    fn loot_access(&self, player: &Resident, bundle: EntityId) -> Result<&Bundle, LootCloseReason> {
        let bundle = self.ground.bundles.get(&bundle).ok_or(LootCloseReason::Gone)?;
        if !self.bundle_visible(bundle, player.character.id)
            || !self.regions.within(
                self.regions.at(bundle.position),
                self.regions.at(player.spawn.position),
            )
        {
            return Err(LootCloseReason::NotAllowed);
        }
        if distance(bundle.position, player.spawn.position) > self.simulation.ground.open_range {
            return Err(LootCloseReason::TooFar);
        }
        Ok(bundle)
    }

    fn open_loot(&mut self, entity: EntityId, id: EntityId) {
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let result = if player.alive() && !player.inventory.trading() {
            self.loot_access(player, id).map(|bundle| {
                let record = bundle
                    .familiar
                    .as_ref()
                    .map(|record| self.wire_familiar_record(record));
                (record, bundle.contents())
            })
        } else {
            Err(LootCloseReason::NotAllowed)
        };
        if let Some(player) = self.residents.get_mut(&entity) {
            match result {
                Ok((record, contents)) => {
                    for message in super::super::familiars::record_messages(record, false, &[]) {
                        player.output.send(Role::World, message);
                    }
                    player.open_loot.insert(id);
                    player.output.send(Role::World, contents);
                }
                Err(LootCloseReason::TooFar) => player.close_loot(id, LootCloseReason::TooFar),
                Err(_) => player.close_loot(id, LootCloseReason::NotAllowed),
            }
        }
    }

    async fn take_loot(
        &mut self,
        entity: EntityId,
        request: LootTake,
        companion: bool,
    ) -> Result<(), ItemCode> {
        let player = self.residents.get(&entity).ok_or(ItemCode::Stale)?;
        if !player.alive() {
            return Err(ItemCode::Dead);
        }
        if player.inventory.trading() {
            return Err(ItemCode::Trading);
        }
        let access = if companion {
            self.ground
                .bundles
                .get(&request.bundle)
                .filter(|bundle| self.bundle_visible(bundle, player.character.id))
                .ok_or(LootCloseReason::NotAllowed)
        } else {
            self.loot_access(player, request.bundle)
        };
        let bundle = match access {
            Ok(bundle) => bundle,
            Err(reason) => {
                if let Some(player) = self.residents.get_mut(&entity) {
                    player.close_loot(request.bundle, reason);
                }
                return Err(match reason {
                    LootCloseReason::Gone => ItemCode::Stale,
                    LootCloseReason::TooFar => ItemCode::TooFar,
                    _ => ItemCode::NotAllowed,
                });
            }
        };
        if player.inventory.transfer_pending {
            return Err(ItemCode::Busy);
        }
        if let Some(index) = request.index {
            let item = bundle.entries.get(&index).ok_or(ItemCode::Stale)?;
            self.pick_up_item(entity, bundle.id, item.clone()).await?;
        } else {
            if bundle.money == 0 {
                return Err(ItemCode::Stale);
            }
            self.pick_up_money(entity, bundle.id)?;
        }
        let Some(bundle) = self.ground.bundles.get_mut(&request.bundle) else {
            return Ok(());
        };
        if let Some(index) = request.index {
            bundle.entries.remove(&index);
        } else {
            bundle.money = 0;
        }
        if bundle.empty() {
            self.remove_bundle(request.bundle, LootCloseReason::Empty);
        } else {
            let message = bundle.contents();
            let position = bundle.position;
            if let Some(viewers) = self.bundle_viewers(request.bundle, position) {
                for player in viewers
                    .iter()
                    .filter_map(|id| self.residents.get(id))
                    .filter(|player| !player.frozen && player.open_loot.contains(&request.bundle))
                {
                    player.output.send(Role::World, message.clone());
                }
            }
        }
        Ok(())
    }

    pub(in crate::zone) async fn take_companion_loot(
        &mut self,
        entity: EntityId,
        id: EntityId,
        wanted: impl Fn(&Self, &ItemInstance) -> bool,
    ) -> bool {
        let Some(player) = self.residents.get(&entity).filter(|player| {
            player.alive() && !player.inventory.trading() && !player.inventory.transfer_pending
        }) else {
            return false;
        };
        let Some(bundle) = self
            .ground
            .bundles
            .get(&id)
            .filter(|bundle| self.bundle_visible(bundle, player.character.id))
        else {
            return false;
        };
        let indices: Vec<_> = bundle
            .entries
            .iter()
            .filter_map(|(&index, item)| wanted(self, item).then_some(index))
            .collect();
        let money = bundle.money != 0;
        for index in money
            .then_some(None)
            .into_iter()
            .chain(indices.into_iter().map(Some))
        {
            let _ = self
                .take_loot(
                    entity,
                    LootTake {
                        seq: 0,
                        bundle: id,
                        index,
                    },
                    true,
                )
                .await;
        }
        true
    }

    pub(super) fn reserve_ground_serials(&self, slots: usize) -> ItemOutcome<Vec<u64>> {
        if slots == 0 {
            return Ok(Vec::new());
        }
        let serials = self.simulation.serials.get(&self.world).ok_or(ItemError::Other)?;
        serials.refill(&self.simulation.storage, self.world);
        serials.allocate(self.world, slots)
    }

    fn plan_pickup(
        &self,
        player: &Resident,
        item: &ItemInstance,
        familiar: Option<&cs_storage::FamiliarRecord>,
    ) -> ItemOutcome<Places> {
        if player.inventory.transfer_pending {
            return Err(ItemError::Busy);
        }
        let profile = &self.simulation.inventory;
        let before = from_slots(&player.character.state.inventory);
        let incoming = familiar.map(|record| {
            let mut incoming = player.familiar.clone();
            incoming.records.insert(record.serial, record.clone());
            incoming
        });
        let mut context = player.item_player(&self.rules);
        if let Some(incoming) = &incoming {
            context.familiar = Some(incoming);
        }
        let allowed_weight = capacity(
            profile,
            &self.rules,
            profile.custom_capacity.then_some(&context.rule_view),
        );
        let plan = profile.plan_put(&before, item, item.count, &context, None)?;
        let places = if familiar.is_some() {
            if !plan.moves_whole_into_empty(item.count) {
                return Err(ItemError::Space);
            }
            plan.finish(|_| Ok(vec![item.serial]))?
        } else {
            plan.finish(|slots| self.reserve_ground_serials(slots))?
        };
        if player
            .inventory
            .locked_places
            .iter()
            .any(|place| before.get(place) != places.get(place))
        {
            return Err(ItemError::Busy);
        }
        check_weight(
            profile.weight(&places, player.familiar.active.is_some()),
            allowed_weight,
        )?;
        Ok(places)
    }

    fn pickup_receiver(
        &self,
        taker: &Resident,
        bundle: &Bundle,
        item: &ItemInstance,
        party: Option<(&party::Party, usize)>,
    ) -> Result<(EntityId, Places, Option<usize>), ItemCode> {
        let solo = || {
            Ok((
                taker.spawn.id,
                self.plan_pickup(taker, item, bundle.familiar.as_ref())?,
                None,
            ))
        };
        let settings = &self.simulation.ground;
        let Some((party, turn)) = party else { return solo() };
        let mode = party.mode;
        if mode == party::LootMode::Taker {
            return solo();
        }
        let origin = self.party_range_origin(taker, bundle);
        let eligible = party.eligible(self, origin, settings.party_range);
        let plan = |id| {
            let player = self.resident_in_zone(id)?;
            Some((
                player.spawn.id,
                self.plan_pickup(player, item, bundle.familiar.as_ref()).ok()?,
            ))
        };
        let view = party.view(self, origin, Some((mode, &eligible)));
        let args = [
            view,
            taker.inventory_rule_view(),
            Value::record([
                ("item", Value::Int(item.item.into())),
                ("count", Value::Int(item.count.into())),
            ]),
            Value::Rng(self.npcs.rng.clone()),
        ];
        if let Some(result) = self.rules.call_override("party_loot_receiver", &args) {
            if matches!(result, Value::Nil) {
                return Err(ItemCode::NotAllowed);
            }
            if let Some(id) = party::char_id(&result).filter(|id| eligible.contains(id))
                && let Some(player) = self.resident_in_zone(id)
            {
                return Ok((
                    player.spawn.id,
                    self.plan_pickup(player, item, bundle.familiar.as_ref())?,
                    None,
                ));
            }
            warn!(
                party = party.id,
                "party_loot_receiver selected an ineligible receiver"
            );
        }
        let members: Vec<_> = party.members.iter().map(|member| member.id).collect();
        if let Some((_, (receiver, places), turn)) =
            party::default_receiver(mode, &members, taker.character.id, turn, &self.npcs.rng, |id| {
                eligible.contains(&id).then(|| plan(id)).flatten()
            })
        {
            return Ok((receiver, places, turn));
        }
        if eligible.contains(&taker.character.id) {
            return solo();
        }
        Err(ItemCode::TooFar)
    }

    async fn pick_up_item(
        &mut self,
        entity: EntityId,
        id: EntityId,
        item: ItemInstance,
    ) -> Result<(), ItemCode> {
        let taker = self.residents.get(&entity).ok_or(ItemCode::Stale)?;
        let party = self.loot_party(taker.character.id);
        let bundle = self.ground.bundles.get(&id).ok_or(ItemCode::Stale)?;
        let old_turn = party
            .as_ref()
            .map(|p| *p.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        let (receiver, places, next_turn) =
            self.pickup_receiver(taker, bundle, &item, party.as_ref().zip(old_turn))?;
        let player = self.residents.get(&receiver).ok_or(ItemCode::Stale)?;
        let before = from_slots(&player.character.state.inventory);
        let time = now();
        let audit = places
            .iter()
            .filter_map(|(place, placed)| {
                let count = placed
                    .count
                    .saturating_sub(before.get(place).map_or(0, |old| old.count));
                if count == 0 {
                    return None;
                }
                let mut placed = placed.clone();
                placed.count = count;
                let mut row = log(
                    &player.character,
                    ItemLogKind::PickUp,
                    Some(placed),
                    0,
                    true,
                    time,
                );
                row.from = Some(ItemParty::Bundle(bundle.id));
                row.related_serial = (item.serial != 0).then_some(item.serial);
                Some(row)
            })
            .collect();
        let notice = LootNotice {
            taker: taker.character.name.clone(),
            receiver: player.character.name.clone(),
            item: item.item,
            count: u64::from(item.count),
        };
        if let Some(mut record) = bundle.familiar.clone() {
            let money = player.character.state.money;
            let holder = player.character.id;
            let revision = self
                .persist_familiar_holdings(receiver, &places, money, audit, None)
                .await?;
            record.holder = Some(holder);
            let serial = record.serial;
            if let Some(player) = self.residents.get_mut(&receiver) {
                player.character.state.item_revision = revision;
                player.familiar.records.insert(serial, record);
            }
            self.send_owner_record(receiver, serial);
        } else if self.simulation.storage.append_item_log(audit).is_err() {
            return Err(ItemCode::Other);
        }
        self.apply_ground_inventory(receiver, Some(places), None, InventoryReason::PickUp);
        if let (Some(party), Some(before), Some(next)) = (&party, old_turn, next_turn) {
            let mut turn = party
                .turn
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *turn == before {
                *turn = next;
            }
        }
        self.send_loot_notice(party.as_ref(), entity, notice);
        Ok(())
    }

    fn pick_up_money(&mut self, entity: EntityId, id: EntityId) -> Result<(), ItemCode> {
        let taker = self.residents.get(&entity).ok_or(ItemCode::Stale)?;
        let party = self.loot_party(taker.character.id);
        let bundle = self.ground.bundles.get(&id).ok_or(ItemCode::Stale)?;
        let (shares, kind) = if let Some(party) = &party {
            (self.money_shares(party, taker, bundle), ItemLogKind::PartyShare)
        } else {
            (vec![(taker.character.id, bundle.money)], ItemLogKind::LootMoney)
        };
        if shares.is_empty() {
            return Err(ItemCode::TooFar);
        }
        let mut credits = Vec::new();
        let mut audit = Vec::new();
        let time = now();
        for (receiver, amount) in shares.into_iter().filter(|(_, amount)| *amount != 0) {
            let player = self.resident_in_zone(receiver).ok_or(ItemCode::Stale)?;
            if player.inventory.transfer_pending {
                return Err(ItemCode::Busy);
            }
            let (amount, bonus) = self.loot_or_party_share_money_bonus(player.spawn.id, amount);
            let old = player.character.state.money;
            let (money, excess) = credit_reward(old, amount, self.simulation.inventory.money_max);
            if money != old {
                let mut row = log(&player.character, kind, None, money - old, true, time);
                row.from = Some(ItemParty::Bundle(bundle.id));
                audit.push(row);
            }
            if excess != 0 {
                let mut row = log(&player.character, kind, None, excess, false, time);
                row.from = Some(ItemParty::Bundle(bundle.id));
                row.to = Some(ItemParty::Discarded);
                audit.push(row);
            }
            credits.push((
                player.spawn.id,
                money,
                bonus,
                LootNotice {
                    taker: taker.character.name.clone(),
                    receiver: player.character.name.clone(),
                    item: 0,
                    count: money - old,
                },
            ));
        }
        if !audit.is_empty() && self.simulation.storage.append_item_log(audit).is_err() {
            return Err(ItemCode::Other);
        }
        for (receiver, money, bonus, notice) in credits {
            self.send_money_bonus(receiver, bonus);
            self.apply_ground_inventory(receiver, None, Some(money), InventoryReason::PickUp);
            // ISV-053 (Q-1413): each credited player gets its own share; an uncredited one none.
            if notice.count != 0
                && let Some(player) = self.residents.get(&receiver)
            {
                player.output.send(Role::World, ServerMessage::LootNotice(notice));
            }
        }
        Ok(())
    }

    fn money_shares(&self, party: &party::Party, taker: &Resident, bundle: &Bundle) -> Vec<(CharId, u64)> {
        let settings = &self.simulation.ground;
        let origin = self.party_range_origin(taker, bundle);
        let eligible = party.eligible(self, origin, settings.party_range);
        let args = [
            party.view(self, origin, Some((party.mode, &eligible))),
            taker.inventory_rule_view(),
            Value::Int(bundle.money as i64),
        ];
        if let Some(Value::List(list)) = self.rules.call_override("party_money_share", &args) {
            let mut ids = BTreeSet::new();
            let shares: Option<Vec<_>> = list
                .iter()
                .map(|share| {
                    let id = party::char_id(&share.field("character")?)?;
                    let amount = u64::try_from(share.field("amount")?.as_int()?).ok()?;
                    (eligible.contains(&id) && ids.insert(id)).then_some((id, amount))
                })
                .collect();
            if let Some(shares) = shares
                && shares
                    .iter()
                    .try_fold(0u64, |sum, (_, amount)| sum.checked_add(*amount))
                    == Some(bundle.money)
            {
                return shares;
            }
            warn!(party = party.id, "invalid party_money_share distribution");
        }
        party::equal_shares(&eligible, taker.character.id, bundle.money)
    }

    /// ISV-053 (Q-1440): the party range and the pickup view's distances are measured from the
    /// bundle, or from the taker under `ground.party_range_from` `taker`.
    fn party_range_origin(&self, taker: &Resident, bundle: &Bundle) -> [f32; 3] {
        if self.simulation.ground.party_range_from_taker {
            taker.spawn.position
        } else {
            bundle.position
        }
    }

    /// ISV-053 (Q-1413): an item notice goes to every party member in the bundle's zone, or to a
    /// solo taker.
    fn send_loot_notice(&self, party: Option<&party::Party>, taker: EntityId, notice: LootNotice) {
        let message = ServerMessage::LootNotice(notice);
        match party {
            Some(party) => {
                for player in party
                    .members
                    .iter()
                    .filter_map(|member| self.resident_in_zone(member.id))
                {
                    player.output.send(Role::World, message.clone());
                }
            }
            None => {
                if let Some(player) = self.residents.get(&taker) {
                    player.output.send(Role::World, message);
                }
            }
        }
    }

    fn apply_ground_inventory(
        &mut self,
        entity: EntityId,
        places: Option<Places>,
        money: Option<u64>,
        reason: InventoryReason,
    ) {
        let Some(player) = self.residents.get_mut(&entity) else {
            return;
        };
        let profile = &self.simulation.inventory;
        let before = player.character.state.inventory.clone();
        if let Some(money) = money {
            player.character.state.money = money;
        }
        if let Some(places) = places {
            player.commit_inventory(
                profile,
                &self.rules,
                &self.simulation.stats,
                &before,
                places,
                reason,
            );
        } else {
            player.publish_inventory(profile, &self.rules, &before, reason, None);
        }
        self.publish_inventory_looks(entity);
    }
}
