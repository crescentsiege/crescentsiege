use std::time::Duration;

use cs_proto::{
    ClientMessage, EntityId, InventoryReason, ItemCode, ItemDestroy, ItemDetail, ItemMove, ItemResult,
    ItemUse, MoneyMove, MoneyPlace, Pos, Repair, Role, ServerMessage, ShopBuy, ShopSell, SpendStatPoint,
};
use cs_script::Value;
use cs_storage::{CharId, ItemInstance, ItemLogEntry, ItemLogKind, ItemPlace, StatValue};
use cs_world::items::ItemValue;
use tokio::sync::oneshot;

use crate::inventory::{
    InventoryProfile, ItemError, MoveRequest, Places, check_familiar, column, from_slots, into_slots, log,
    requested_count, take,
};
use crate::login::now;
use crate::zone::rules::{item_rule, item_rule_code};

use super::storage::StoragePlan;
use super::trade::TradeRequest;
use super::{Cooldown, Resident, Zone};

#[derive(Debug)]
pub(crate) enum Request {
    Move(ItemMove),
    Destroy(ItemDestroy),
    Use(ItemUse),
    Spend(SpendStatPoint),
    Buy(ShopBuy),
    Sell(ShopSell),
    Repair(Repair),
}

#[derive(Debug)]
pub(crate) struct TransferRequest(TransferAction);

#[derive(Debug)]
enum TransferAction {
    Trade(TradeRequest),
    Money(MoneyMove),
}

impl TransferRequest {
    pub(crate) fn from_client(message: &ClientMessage) -> Option<Self> {
        let action = match message {
            ClientMessage::MoneyMove(request) => TransferAction::Money(request.clone()),
            ClientMessage::TradeAsk(ask) => TransferAction::Trade(TradeRequest::Ask(ask.target)),
            ClientMessage::TradeAnswer(answer) => TransferAction::Trade(TradeRequest::Answer(answer.accept)),
            ClientMessage::TradeOffer(offer) => TransferAction::Trade(TradeRequest::Offer(offer.clone())),
            ClientMessage::TradeDecide(_) => TransferAction::Trade(TradeRequest::Decide),
            ClientMessage::TradeCancel(_) => TransferAction::Trade(TradeRequest::Cancel),
            _ => return None,
        };
        Some(Self(action))
    }
}

impl Request {
    pub(crate) fn from_client(message: &ClientMessage) -> Option<Self> {
        Some(match message {
            ClientMessage::ItemMove(value) => Self::Move(value.clone()),
            ClientMessage::ItemDestroy(value) => Self::Destroy(value.clone()),
            ClientMessage::ItemUse(value) => Self::Use(value.clone()),
            ClientMessage::SpendStatPoint(value) => Self::Spend(value.clone()),
            ClientMessage::ShopBuy(value) => Self::Buy(value.clone()),
            ClientMessage::ShopSell(value) => Self::Sell(value.clone()),
            ClientMessage::Repair(value) => Self::Repair(value.clone()),
            _ => return None,
        })
    }

    fn seq(&self) -> u16 {
        match self {
            Self::Move(value) => value.seq,
            Self::Destroy(value) => value.seq,
            Self::Use(value) => value.seq,
            Self::Spend(value) => value.seq,
            Self::Buy(value) => value.seq,
            Self::Sell(value) => value.seq,
            Self::Repair(value) => value.seq,
        }
    }

    fn places(&self) -> (Option<(ItemPlace, u64)>, Option<ItemPlace>) {
        match self {
            Self::Move(value) => (Some((place(&value.from), value.serial)), Some(place(&value.to))),
            Self::Destroy(value) => (Some((place(&value.at), value.serial)), None),
            Self::Use(value) => (Some((place(&value.at), value.serial)), None),
            Self::Spend(_) => (None, None),
            Self::Buy(value) => (None, value.to.as_ref().map(place)),
            Self::Sell(value) => (Some((place(&value.at), value.serial)), None),
            Self::Repair(value) => (Some((place(&value.at), value.serial)), None),
        }
    }

    fn allows_dead(&self, profile: &InventoryProfile, source: Option<&ItemInstance>) -> bool {
        match self {
            Self::Move(value) => profile.is_bag(value.from.area) && profile.is_bag(value.to.area),
            Self::Use(_) => source
                .and_then(|source| profile.catalog.resolve(source.item))
                .is_some_and(|item| matches!(item.get("use_dead"), Some(ItemValue::Bool(true)))),
            _ => false,
        }
    }
}

pub(super) fn place(pos: &Pos) -> ItemPlace {
    ItemPlace {
        area: pos.area,
        index: pos.index,
    }
}

struct Refusal {
    code: ItemCode,
    detail: Option<ItemDetail>,
}

impl From<ItemError> for Refusal {
    fn from(error: ItemError) -> Self {
        ItemCode::from(error).into()
    }
}

impl From<ItemCode> for Refusal {
    fn from(code: ItemCode) -> Self {
        Self { code, detail: None }
    }
}

fn update_stat(stats: &mut Vec<StatValue>, id: u16, value: i32) {
    if let Some(stat) = stats.iter_mut().find(|stat| stat.id == id) {
        stat.value = value;
    } else {
        stats.push(StatValue { id, value });
    }
}

impl Zone {
    pub(in crate::zone) fn transfer_request(
        &mut self,
        character: CharId,
        request: TransferRequest,
        done: oneshot::Sender<()>,
    ) {
        let Some(player) = self.resident_in_zone(character) else {
            tracing::debug!(%character, "ignored item transfer request after leaving the zone");
            let _ = done.send(());
            return;
        };
        let entity = player.spawn.id;
        match request.0 {
            TransferAction::Trade(request) => self.trade_request(entity, request),
            TransferAction::Money(request)
                if request.from == MoneyPlace::Carried && request.to == MoneyPlace::Trade =>
            {
                let code = self.offer_trade_money(entity, request.amount);
                self.send_item_result(entity, request.seq, code, None);
            }
            TransferAction::Money(request) => return self.storage_money(entity, request, done),
        }
        let _ = done.send(());
    }

    pub(in crate::zone) async fn item_request(
        &mut self,
        character: CharId,
        request: Request,
        done: oneshot::Sender<()>,
    ) {
        let Some(player) = self.resident_in_zone(character) else {
            tracing::debug!(%character, "ignored item request after leaving the zone");
            let _ = done.send(());
            return;
        };
        let entity = player.spawn.id;
        let seq = request.seq();
        match self.apply_item_request(entity, &request).await {
            Ok(Some(plan)) => self.begin_storage_move(entity, seq, done, plan),
            outcome => {
                let result = outcome.err().unwrap_or_else(|| ItemCode::Ok.into());
                if result.code == ItemCode::TooFar
                    && matches!(request, Request::Buy(_) | Request::Sell(_) | Request::Repair(_))
                    && let Some(player) = self.residents.get_mut(&entity)
                {
                    player.close_npc_window(Some(ItemCode::TooFar));
                }
                self.send_item_result(entity, seq, result.code, result.detail);
                if result.code == ItemCode::PriceChanged && matches!(request, Request::Buy(_)) {
                    self.refresh_shop_window(entity, true);
                }
                let _ = done.send(());
            }
        }
    }

    pub(in crate::zone) fn send_item_result(
        &mut self,
        entity: EntityId,
        seq: u16,
        code: ItemCode,
        detail: Option<ItemDetail>,
    ) {
        self.publish_inventory_looks(entity);
        if let Some(player) = self.residents.get(&entity).filter(|player| !player.frozen) {
            if code == ItemCode::Other {
                tracing::warn!(%entity, seq, "item request failed");
            }
            player.output.send(
                Role::World,
                ServerMessage::ItemResult(ItemResult { seq, code, detail }),
            );
        }
    }

    async fn apply_item_request(
        &mut self,
        entity: EntityId,
        request: &Request,
    ) -> Result<Option<StoragePlan>, Refusal> {
        let inventory = self.simulation.inventory.clone();
        let profile = &inventory;
        let player = self
            .residents
            .get(&entity)
            .filter(|player| !player.frozen)
            .ok_or(ItemCode::Stale)?;
        let previous = player.character.state.inventory.clone();
        let mut before = from_slots(&previous);
        let storage_move = matches!(request, Request::Move(_)) && {
            let (source, destination) = request.places();
            source
                .map(|(at, _)| at)
                .into_iter()
                .chain(destination)
                .any(|place| profile.is_storage(place))
        };
        let storage = player.inventory.storage.as_ref().filter(|_| storage_move);
        if let Some(storage) = storage {
            before.extend(from_slots(&storage.holdings.slots));
        }
        if storage_move
            && storage.is_none()
            && let (Some((source, _)), destination) = request.places()
            && profile.is_storage(source)
        {
            let code = if !profile.exists(source, &before, false)
                || destination.is_some_and(|place| !profile.exists(place, &before, false))
            {
                ItemCode::Stale
            } else if !player.alive() {
                ItemCode::Dead
            } else if player.inventory.trading() {
                ItemCode::Trading
            } else {
                ItemCode::WrongState
            };
            return Err(code.into());
        }
        let source = check_request(request, profile, player, &before)?;
        let not_empty = |item: &ItemInstance| {
            check_familiar(Some(&player.familiar), item).map_err(|detail| Refusal {
                code: ItemCode::NotAllowed,
                detail: Some(detail),
            })
        };
        if let Some((at, item)) = source {
            match request {
                Request::Destroy(_) | Request::Sell(_) => not_empty(item)?,
                Request::Move(request) if profile.is_storage(place(&request.to)) => not_empty(item)?,
                Request::Move(request) if profile.is_storage(at) => {
                    if let Some(item) = before.get(&place(&request.to)) {
                        not_empty(item)?;
                    }
                }
                _ => {}
            }
        }
        if storage_move {
            self.validate_storage_session(player, storage.ok_or(ItemCode::WrongState)?)?;
        }

        match request {
            Request::Spend(request) => return self.spend_stat_point(entity, request).map(|()| None),
            Request::Buy(request) => {
                self.buy_from_shop(entity, request, &before).await?;
                return Ok(None);
            }
            _ => {}
        }

        let (at, item) = source.ok_or(ItemCode::Stale)?;
        let mut audit = Vec::new();
        let mut cooldown = None;
        let mut skill = None;
        let (planned, reason) = match request {
            Request::Move(request) => {
                let player_view = player.item_player(&self.rules);
                let to = place(&request.to);
                let places = profile.move_place(
                    &before,
                    &MoveRequest {
                        from: at,
                        to,
                        serial: request.serial,
                        count: request.count,
                        storage_capacity: storage.map(|_| {
                            super::capacity(
                                profile,
                                &self.rules,
                                profile.custom_capacity.then_some(&player_view.rule_view),
                            )
                        }),
                    },
                    &player_view,
                    || {
                        let serials = self.simulation.serials.get(&self.world).ok_or(ItemError::Other)?;
                        serials.refill(&self.simulation.storage, self.world);
                        serials
                            .allocate(self.world, 1)?
                            .into_iter()
                            .next()
                            .ok_or(ItemError::Other)
                    },
                )?;
                (places, InventoryReason::Move)
            }
            Request::Destroy(request) => {
                let count = requested_count(item, request.count)?;
                let area = profile.areas.get(&at.area).ok_or(ItemCode::Stale)?;
                if !area.destroy || profile.has_flag(item, "no_destroy") {
                    return Err(ItemCode::NotAllowed.into());
                }
                let mut places = before.clone();
                audit.push(remove_item(
                    profile,
                    player,
                    &mut places,
                    at,
                    item,
                    count,
                    ItemLogKind::Destroy,
                )?);
                (places, InventoryReason::Destroy)
            }
            Request::Use(request) => {
                let use_plan = self.check_item_use(player, at, item, request)?;
                if let Some(kind) = use_plan.opens {
                    let result = self
                        .simulation
                        .clans(self.world)
                        .ok_or(ItemCode::Unavailable)?
                        .open_name_change(player.character.id, kind, Some(item.serial));
                    if result.is_ok()
                        && !use_plan.delay.is_zero()
                        && let Some(player) = self.residents.get_mut(&entity)
                    {
                        player
                            .inventory
                            .cooldowns
                            .insert(use_plan.group, self.tick_at + use_plan.delay);
                    }
                    return Ok(None);
                }
                let count = use_plan.count;
                // SKS-039 (Q-2242): an item that consumes nothing itself pays its skill's `item`
                // cost at fire, from this place first.
                let used = (count == 0).then_some(at);
                skill = use_plan.skill.map(|skill| {
                    crate::zone::skills::Input::item(skill, item.item, used, request, &self.simulation.skills)
                });
                let mut places = before.clone();
                if count > 0 {
                    audit.push(remove_item(
                        profile,
                        player,
                        &mut places,
                        at,
                        item,
                        count,
                        ItemLogKind::Use,
                    )?);
                }
                cooldown = Some((use_plan.group, use_plan.delay));
                (places, InventoryReason::Use)
            }
            Request::Sell(request) => {
                self.sell_to_shop(entity, request, &before, at, item).await?;
                return Ok(None);
            }
            Request::Repair(request) => {
                self.repair_at_npc(entity, request, &before, at, item)?;
                return Ok(None);
            }
            Request::Spend(_) | Request::Buy(_) => return Err(ItemCode::Stale.into()),
        };
        if before
            .keys()
            .chain(planned.keys())
            .any(|&place| player.inventory.place_locked(place) && before.get(&place) != planned.get(&place))
        {
            return Err(ItemCode::Busy.into());
        }
        if let Some(session) = storage
            && let Request::Move(request) = request
        {
            return Ok((before != planned).then(|| {
                StoragePlan::new(profile, player, session, at, place(&request.to), &before, planned)
            }));
        }
        let cast = if let Some(input) = skill {
            match self.prepare_cast(entity, input) {
                Ok(cast) => Some(cast),
                Err(failure) => {
                    self.skill_failed(entity, input, None, failure);
                    return Ok(None);
                }
            }
        } else {
            None
        };
        if let Some(area) = profile.companion_area()
            && let Some(id) = self.active_familiar(entity)
            && before
                .keys()
                .chain(planned.keys())
                .any(|place| place.area == area && before.get(place) != planned.get(place))
            && let Some(mut record) = self.live_record(id).cloned()
        {
            let slots = into_slots(planned.clone())
                .into_iter()
                .filter(|slot| slot.place.area == area)
                .collect::<Vec<_>>();
            record.has_contents = !slots.is_empty();
            let change = cs_storage::FamiliarWrite {
                record,
                places: Some(slots),
                unique_name: false,
            };
            let weight = profile.weight(&planned, true);
            let current = self
                .residents
                .get(&entity)
                .ok_or(ItemCode::Stale)?
                .inventory
                .summary
                .weight
                .capacity;
            crate::inventory::check_weight(weight, current)?;
            self.commit_familiar_inventory(entity, planned, change, audit, reason)
                .await
                .map_err(|_| ItemCode::Other)?;
            self.refresh_companion_equipment(id);
            if let Some(cast) = cast {
                self.begin_cast(cast).await;
            }
            return Ok(None);
        }
        if self
            .residents
            .get(&entity)
            .is_some_and(|player| player.familiar.records.contains_key(&item.serial))
            && !planned
                .values()
                .any(|replacement| replacement.serial == item.serial)
        {
            let money = self
                .residents
                .get(&entity)
                .ok_or(ItemCode::Stale)?
                .character
                .state
                .money;
            self.persist_familiar_item_removal(
                entity,
                item.serial,
                &planned,
                money,
                std::mem::take(&mut audit),
            )
            .await?;
        }
        if !audit.is_empty() {
            self.simulation
                .storage
                .append_item_log(audit)
                .map_err(|_| ItemCode::Other)?;
        }
        let player = self.residents.get_mut(&entity).ok_or(ItemCode::Stale)?;
        if let Some((group, delay)) = cooldown.filter(|(_, delay)| !delay.is_zero()) {
            player.inventory.cooldowns.insert(group, self.tick_at + delay);
        }
        if before != planned {
            player.commit_inventory(
                &self.simulation.inventory,
                &self.rules,
                &self.simulation.stats,
                &previous,
                planned,
                reason,
            );
        }
        if let Some(cast) = cast {
            self.begin_cast(cast).await;
        }
        Ok(None)
    }

    fn check_item_use(
        &self,
        player: &Resident,
        at: ItemPlace,
        item: &ItemInstance,
        request: &ItemUse,
    ) -> Result<ItemUsePlan, Refusal> {
        let profile = &self.simulation.inventory;
        if !profile.areas.get(&at.area).is_some_and(|area| area.use_item) || profile.has_flag(item, "no_use")
        {
            return Err(ItemCode::NotAllowed.into());
        }
        let view = profile.catalog.resolve(item.item).ok_or(ItemCode::Unavailable)?;
        let target = request
            .target
            .and_then(|id| self.entity_view(id).ok().flatten())
            .map_or(Value::Nil, |view| view.value());
        let args = [
            player.inventory_rule_view(),
            profile.item_view(view, item),
            target,
        ];
        let code = item_rule_code(item_rule(Some(&self.rules), "can_use", &args).as_ref());
        if code != ItemCode::Ok {
            return Err(code.into());
        }
        let group = match column(view, "cooldown_group") {
            0 => Cooldown::Item(item.item),
            group => Cooldown::Group(group as u16),
        };
        if player
            .inventory
            .cooldowns
            .get(&group)
            .is_some_and(|until| *until > self.tick_at)
        {
            return Err(ItemCode::Cooldown.into());
        }
        let outcome = item_rule(Some(&self.rules), "use_item", &args).ok_or(ItemCode::Unavailable)?;
        let code = item_rule_code(outcome.field("code").as_ref());
        if code != ItemCode::Ok {
            return Err(code.into());
        }
        let opens = match outcome.field("opens").as_ref().and_then(Value::as_str) {
            Some("name_change_character") => Some(cs_proto::NameChangeKind::Character),
            Some("name_change_clan") => Some(cs_proto::NameChangeKind::Clan),
            _ => None,
        };
        let count = outcome
            .field("consume")
            .and_then(|v| v.as_int())
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        if opens.is_none() && count > item.count {
            return Err(ItemCode::Unavailable.into());
        }
        let delay = match view.get("use_cooldown") {
            Some(ItemValue::F32(seconds)) => Duration::try_from_secs_f32(seconds).unwrap_or_default(),
            _ => Duration::ZERO,
        };
        let skill = outcome
            .field("skill")
            .and_then(|value| u32::try_from(value.as_int()?).ok());
        Ok(ItemUsePlan {
            count,
            group,
            delay,
            skill,
            opens,
        })
    }

    fn spend_stat_point(&mut self, entity: EntityId, request: &SpendStatPoint) -> Result<(), Refusal> {
        let stats = &self.simulation.stats;
        let (stat_name, pool) = stats.stat_point_spend(request.stat).ok_or(ItemCode::NotAllowed)?;
        let player = self.residents.get_mut(&entity).ok_or(ItemCode::Stale)?;
        let args = [
            player.inventory_rule_view(),
            Value::Str(stat_name.to_owned()),
            Value::Int(request.points.into()),
        ];
        // The rule answers a u32; a cost no pool covers (Q-1333's 4,294,967,295) is refused below.
        let cost = item_rule(Some(&self.rules), "stat_point_cost", &args)
            .and_then(|v| v.as_int())
            .and_then(|v| u32::try_from(v).ok())
            .ok_or(ItemCode::NotAllowed)?;
        let current = |id| {
            player
                .character
                .state
                .stats
                .iter()
                .find(|stat| stat.id == id)
                .map_or(0, |stat| stat.value)
        };
        let remaining = i64::from(current(pool))
            .checked_sub(i64::from(cost))
            .filter(|amount| *amount >= 0)
            .and_then(|amount| i32::try_from(amount).ok())
            .ok_or(ItemCode::NotAllowed)?;
        let raised = if pool == request.stat {
            remaining
        } else {
            current(request.stat)
        };
        let value = raised
            .checked_add(request.points.into())
            .ok_or(ItemCode::NotAllowed)?;
        update_stat(&mut player.character.state.stats, pool, remaining);
        update_stat(&mut player.character.state.stats, request.stat, value);
        player.rederive(stats, &self.rules);
        player.publish_snapshot();
        player.send_stats();
        player.refresh_inventory_capacity(&self.simulation.inventory, &self.rules);
        Ok(())
    }
}

fn check_request<'a>(
    request: &Request,
    profile: &InventoryProfile,
    player: &Resident,
    places: &'a Places,
) -> Result<Option<(ItemPlace, &'a ItemInstance)>, ItemCode> {
    let (source, destination) = request.places();
    let source_item = if let Some((at, serial)) = source {
        let item = places
            .get(&at)
            .filter(|item| {
                item.serial == serial && profile.exists(at, places, player.familiar.active.is_some())
            })
            .ok_or(ItemCode::Stale)?;
        Some((at, item))
    } else {
        None
    };
    if destination.is_some_and(|place| !profile.exists(place, places, player.familiar.active.is_some())) {
        return Err(ItemCode::Stale);
    }
    if !player.alive() && !request.allows_dead(profile, source_item.map(|(_, item)| item)) {
        return Err(ItemCode::Dead);
    }
    if player.inventory.trading() {
        return Err(ItemCode::Trading);
    }
    if player.inventory.transfer_pending
        || source_item
            .map(|(at, _)| at)
            .into_iter()
            .chain(destination)
            .any(|place| player.inventory.place_locked(place))
    {
        return Err(ItemCode::Busy);
    }
    Ok(source_item)
}

struct ItemUsePlan {
    count: u32,
    group: Cooldown,
    delay: Duration,
    skill: Option<u32>,
    opens: Option<cs_proto::NameChangeKind>,
}

fn remove_item(
    profile: &InventoryProfile,
    player: &Resident,
    places: &mut Places,
    at: ItemPlace,
    item: &ItemInstance,
    count: u32,
    kind: ItemLogKind,
) -> Result<ItemLogEntry, ItemError> {
    if count == item.count && !profile.can_remove(at, places) {
        return Err(ItemError::NotAllowed);
    }
    let taken = take(places, at, item.serial, count)?;
    Ok(log(&player.character, kind, Some(taken), 0, false, now()))
}

impl Resident {
    pub(in crate::zone) fn commit_inventory(
        &mut self,
        profile: &InventoryProfile,
        rules: &crate::zone::rules::Rules,
        stats: &crate::world::Stats,
        previous: &[cs_storage::InventorySlot],
        planned: Places,
        reason: InventoryReason,
    ) {
        self.character.state.inventory = into_slots(planned).into();
        self.refresh_worn(stats, rules, profile, previous, true);
        self.publish_inventory(profile, rules, previous, reason, None);
    }
}
