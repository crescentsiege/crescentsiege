use cs_profile::{Profile, ProfileValue};
use cs_proto::{
    CharSummary, ClientMessage, EntityId, ItemCode, Role, SealCandidate, SealCandidates, SealCharacter,
    SealInfo, SealInfoRequest, SealList, SealMode, SealPlace, SealSkillPage, ServerMessage, UnsealCharacter,
};
use cs_script::Value;
use cs_storage::{
    AccountId, CharId, Character, GmLevel, ItemHoldings, ItemInstance, ItemLogKind, ItemParty, ItemPlace,
    ItemTransfer, ServiceSecret, StorageHandle, WorldId,
    seals::{Action, Change, Request as StoreRequest, Response},
    world::{WorldRequest, WorldResponse},
};
use tokio::sync::oneshot;
use zeroize::Zeroizing;

use super::{Resident, TransferReply, Zone, requests::place, service};
use crate::{
    inventory::{check_weight, from_slots, initial_item, into_slots, log, take, wire_place},
    login::now,
    zone::{
        item_extras::{Refusal, records, refusal, script_refusal},
        npc::combat,
        rules::player_view,
    },
};

#[derive(Debug)]
pub(in crate::zone) struct Settings {
    pub(crate) enabled: bool,
    inputs: Vec<u32>,
    result: Option<u32>,
    state: u8,
    code_service: Option<u16>,
    min_level: u16,
    cost: u64,
}

impl Settings {
    pub(in crate::zone) fn load(profile: &Profile) -> Self {
        let int = |key| profile.int(key).and_then(|n| u64::try_from(n).ok());
        Self {
            enabled: profile.bool("char_seal.enabled").unwrap_or_default(),
            inputs: profile
                .list("char_seal.seal_items")
                .into_iter()
                .flatten()
                .filter_map(|value| {
                    let ProfileValue::Int(value) = value else {
                        return None;
                    };
                    u32::try_from(*value).ok()
                })
                .collect(),
            result: int("char_seal.result").and_then(|n| u32::try_from(n).ok()),
            state: int("char_seal.result_state")
                .and_then(|n| u8::try_from(n).ok())
                .unwrap_or_default(),
            code_service: int("char_seal.code_service").and_then(|n| u16::try_from(n).ok()),
            min_level: int("char_seal.min_level")
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(1),
            cost: int("char_seal.cost")
                .or_else(|| profile.str("char_seal.cost")?.parse().ok())
                .unwrap_or_default(),
        }
    }
}

#[derive(Debug)]
pub(crate) enum Request {
    List(SealList),
    Seal(SealCharacter),
    Release(UnsealCharacter),
    Info(SealInfoRequest),
}

impl Request {
    pub(crate) fn from_client(message: &ClientMessage) -> Option<Self> {
        Some(match message {
            ClientMessage::SealList(input) => Self::List(input.clone()),
            ClientMessage::SealCharacter(input) => Self::Seal(input.clone()),
            ClientMessage::UnsealCharacter(input) => Self::Release(input.clone()),
            ClientMessage::SealInfoRequest(input) => Self::Info(input.clone()),
            _ => return None,
        })
    }

    fn seq(&self) -> u16 {
        match self {
            Self::List(input) => input.seq,
            Self::Seal(input) => input.seq,
            Self::Release(input) => input.seq,
            Self::Info(input) => input.seq,
        }
    }

    fn mutates(&self) -> bool {
        matches!(self, Self::Seal(_) | Self::Release(_))
    }

    fn item(&self) -> Option<(ItemPlace, u64, SealMode)> {
        match self {
            Self::List(input) => Some((place(&input.at), input.serial, input.mode)),
            Self::Seal(input) => Some((place(&input.at), input.serial, SealMode::Seal)),
            Self::Release(input) => Some((place(&input.at), input.serial, SealMode::Unseal)),
            Self::Info(_) => None,
        }
    }
}

struct Lookup {
    target: Option<Character>,
    slots: Vec<Character>,
}

enum Phase {
    Read(oneshot::Receiver<Result<Lookup, Refusal>>),
    Secret {
        target: Box<Character>,
        check: service::SecretReply,
    },
}

pub(in crate::zone) struct Pending {
    entity: EntityId,
    request: Request,
    done: oneshot::Sender<()>,
    phase: Phase,
}

pub(super) struct Commit {
    entity: EntityId,
    seq: u16,
    done: oneshot::Sender<()>,
    pub(super) change: Option<Change>,
    pub(super) record: Option<cs_proto::SealRecord>,
    pub(super) target: CharId,
    pub(super) serial: u64,
    /// The sealed character's reserved clan departure (CSS-157); `None` outside a clan.
    departure: Option<crate::clans::api::SealDeparture>,
}

impl Commit {
    pub(super) fn is_closed(&self) -> bool {
        self.done.is_closed()
    }
}

impl Zone {
    pub(in crate::zone) fn seal_request(
        &mut self,
        entity: EntityId,
        request: Request,
        done: oneshot::Sender<()>,
    ) {
        let account = match self.check_seal_request(entity, &request, false) {
            Ok(account) => account,
            Err(error) => {
                self.reply_seal(entity, request.seq(), done, Err(error));
                return;
            }
        };
        let (target, serial, read_slots) = match &request {
            Request::List(input) => (
                None,
                (input.mode == SealMode::Unseal).then_some(input.serial),
                true,
            ),
            Request::Seal(input) => (Some(CharId(input.character)), None, false),
            Request::Release(input) => (None, Some(input.serial), true),
            Request::Info(input) => (None, Some(input.serial), false),
        };
        let storage = self.simulation.storage.clone();
        let world = self.world;
        let (send, receive) = oneshot::channel();
        tokio::spawn(async move {
            let _ = send.send(lookup(&storage, account, world, target, serial, read_slots).await);
        });
        if request.mutates()
            && let Some(player) = self.residents.get_mut(&entity)
        {
            player.inventory.transfer_pending = true;
        }
        self.pending_seals.push(Pending {
            entity,
            request,
            done,
            phase: Phase::Read(receive),
        });
    }

    fn check_seal_request(
        &self,
        entity: EntityId,
        request: &Request,
        pending: bool,
    ) -> Result<AccountId, Refusal> {
        let config = &self.simulation.seals;
        let profile = &self.simulation.inventory;
        if !config.enabled
            || (matches!(request, Request::Seal(_))
                && config
                    .result
                    .is_none_or(|item| !profile.sealed_items.contains(&item)))
        {
            return Err((ItemCode::Unavailable, None));
        }
        let player = self
            .residents
            .get(&entity)
            .filter(|player| !player.frozen)
            .ok_or((ItemCode::Stale, None))?;
        let account = player.character.account_id.ok_or((ItemCode::Stale, None))?;
        if let Some((at, serial, mode)) = request.item() {
            let places = from_slots(&player.character.state.inventory);
            let item = places
                .get(&at)
                .filter(|item| {
                    item.serial == serial && profile.visible(at.area) && profile.exists(at, &places, false)
                })
                .ok_or((ItemCode::Stale, None))?;
            if !player.alive() {
                return Err((ItemCode::Dead, None));
            }
            if player.inventory.trading() {
                return Err((ItemCode::Trading, None));
            }
            let accepted = match mode {
                SealMode::Seal => config.inputs.contains(&item.item),
                SealMode::Unseal => profile.sealed_items.contains(&item.item),
            };
            if !accepted {
                return Err((ItemCode::NotAllowed, None));
            }
            if !pending
                && (player.inventory.transfer_pending
                    || player.inventory.place_locked(at)
                    || player.inventory.quest_save_pending())
            {
                return Err((ItemCode::Busy, None));
            }
        } else if let Request::Info(input) = request
            && self.visible_seal(player, input.serial).is_none()
        {
            return Err((ItemCode::Stale, None));
        }
        Ok(account)
    }

    fn visible_seal(&self, player: &Resident, serial: u64) -> Option<ItemInstance> {
        let item = player.output.visible_seal_item(serial)?;
        if !self.simulation.inventory.sealed_items.contains(&item.item) {
            return None;
        }
        if let Some(storage) = &player.inventory.storage
            && storage
                .holdings
                .slots
                .iter()
                .any(|slot| slot.item.serial == serial)
            && self.validate_storage_session(player, storage).is_err()
            && !player
                .character
                .state
                .inventory
                .iter()
                .any(|slot| slot.item.serial == serial)
        {
            return None;
        }
        Some(ItemInstance {
            item: item.item,
            serial,
            count: item.count,
            durability: item.durability,
            state: item.state,
            expires: item.expires,
            props: item
                .props
                .into_iter()
                .map(|prop| cs_storage::ItemProperty {
                    id: prop.id,
                    value: prop.value,
                })
                .collect(),
        })
    }

    pub(in crate::zone) fn complete_seal_requests(&mut self) {
        for mut pending in std::mem::take(&mut self.pending_seals) {
            let entity = pending.entity;
            let seq = pending.request.seq();
            let result = match &mut pending.phase {
                Phase::Read(read) => match read.try_recv() {
                    Ok(Ok(loaded)) => self.continue_seal(&mut pending, loaded),
                    Ok(Err(error)) => Err(error),
                    Err(oneshot::error::TryRecvError::Empty) => {
                        self.pending_seals.push(pending);
                        continue;
                    }
                    Err(_) => Err((ItemCode::Other, None)),
                },
                Phase::Secret { target, check } => match check.try_recv() {
                    Ok(Ok(enrolment)) => self
                        .plan_seal(entity, &pending.request, target, None, enrolment)
                        .map(|plan| Next::Commit(Box::new(plan))),
                    Ok(Err(error)) => Err((
                        error.0,
                        error.1.map(|text| cs_proto::ItemDetail {
                            text: text.to_owned(),
                            args: Vec::new(),
                        }),
                    )),
                    Err(oneshot::error::TryRecvError::Empty) => {
                        self.pending_seals.push(pending);
                        continue;
                    }
                    Err(_) => Err((ItemCode::Other, None)),
                },
            };
            match result {
                Ok(Next::Secret(target, check)) => {
                    pending.phase = Phase::Secret { target, check };
                    self.pending_seals.push(pending);
                }
                Ok(Next::Commit(plan)) => {
                    let plan = *plan;
                    self.unlock_seal(entity, pending.request.mutates());
                    self.begin_item_transfer_with(
                        plan.transfer,
                        TransferReply::Seal(Box::new(Commit {
                            entity,
                            seq,
                            done: pending.done,
                            target: plan.change.character,
                            serial: plan.change.serial,
                            change: Some(plan.change),
                            record: plan.record,
                            departure: plan.departure,
                        })),
                    );
                }
                result => {
                    self.unlock_seal(entity, pending.request.mutates());
                    self.reply_seal(entity, seq, pending.done, result.map(|_| ()));
                }
            }
        }
    }

    fn unlock_seal(&mut self, entity: EntityId, locked: bool) {
        if locked && let Some(player) = self.residents.get_mut(&entity) {
            player.inventory.transfer_pending = false;
            for reply in player.inventory.after_transfer_freeze.drain(..) {
                let _ = reply.send(());
            }
        }
    }

    fn continue_seal(&self, pending: &mut Pending, loaded: Lookup) -> Result<Next, Refusal> {
        let entity = pending.entity;
        let account = self.check_seal_request(entity, &pending.request, pending.request.mutates())?;
        let player = self.residents.get(&entity).ok_or((ItemCode::Stale, None))?;
        match &mut pending.request {
            Request::List(request) => {
                if request.mode == SealMode::Unseal && loaded.target.is_none() {
                    return Err((ItemCode::NotAllowed, None));
                }
                let slots = (0..self.simulation.creation.slots)
                    .map(|slot| {
                        let target = loaded.slots.iter().find(|target| target.slot == Some(slot));
                        let selectable = match request.mode {
                            SealMode::Seal => target.is_some_and(|target| {
                                target.id != player.character.id && self.seal_allowed(player, target).is_ok()
                            }),
                            SealMode::Unseal => target.is_none(),
                        };
                        SealCandidate {
                            slot,
                            character: target.map(|target| self.seal_summary(target)),
                            selectable,
                        }
                    })
                    .collect();
                player.output.send(
                    Role::World,
                    ServerMessage::SealCandidates(SealCandidates {
                        mode: request.mode,
                        serial: request.serial,
                        slots,
                    }),
                );
                Ok(Next::Reply)
            }
            Request::Info(request) => {
                let item = self
                    .visible_seal(player, request.serial)
                    .ok_or((ItemCode::Stale, None))?;
                let target = loaded.target.ok_or((ItemCode::Stale, None))?;
                if self
                    .seal_rule(player, &item, "seal_info_allowed")
                    .and_then(|value| value.as_bool())
                    == Some(false)
                {
                    return Err((ItemCode::NotAllowed, None));
                }
                self.send_seal_info(player, request.serial, &target);
                Ok(Next::Reply)
            }
            Request::Seal(request) => {
                let target = loaded
                    .target
                    .filter(|target| {
                        target.summary().is_some_and(|summary| {
                            summary.account_id == account && summary.world == self.world
                        }) && target.name == request.name
                    })
                    .ok_or((ItemCode::Stale, None))?;
                if target.id == player.character.id {
                    return Err((ItemCode::NotAllowed, None));
                }
                self.seal_allowed(player, &target)?;
                let code = Zeroizing::new(std::mem::take(&mut request.code));
                if let Some(character) = combat::view(self, entity)
                    && let Some(output) = self.rules.call_override(
                        "seal_code_check",
                        &[character.value(), Value::Str(code.to_string())],
                    )
                {
                    if output.as_bool() != Some(true) {
                        return Err(refusal(ItemCode::Requirements, "items.service.secret_wrong"));
                    }
                    return self
                        .plan_seal(entity, &pending.request, &target, None, None)
                        .map(|plan| Next::Commit(Box::new(plan)));
                }
                if code.is_empty() {
                    return Err(refusal(ItemCode::Requirements, "items.service.secret_wrong"));
                }
                let key = self
                    .simulation
                    .seals
                    .code_service
                    .and_then(|id| self.simulation.inventory.services.entries.get(&id))
                    .map_or_else(|| "char_seal".to_owned(), |service| service.key.clone());
                let check = self
                    .verify_service_secret(account, key, code, false)
                    .map_err(|error| {
                        (
                            error.0,
                            error.1.map(|text| cs_proto::ItemDetail {
                                text: text.to_owned(),
                                args: Vec::new(),
                            }),
                        )
                    })?;
                Ok(Next::Secret(Box::new(target), check))
            }
            Request::Release(request) => {
                let target = loaded.target.ok_or((ItemCode::NotAllowed, None))?;
                if request.slot >= self.simulation.creation.slots
                    || loaded
                        .slots
                        .iter()
                        .any(|target| target.slot == Some(request.slot))
                {
                    return Err((ItemCode::Stale, None));
                }
                if self.simulation.creation.one_nation
                    && loaded.slots.iter().any(|own| own.nation != target.nation)
                {
                    return Err(refusal(ItemCode::NotAllowed, "items.seal.nation"));
                }
                if target.world != self.world {
                    return Err((ItemCode::NotAllowed, None));
                }
                let slot = request.slot;
                self.plan_seal(entity, &pending.request, &target, Some(slot), None)
                    .map(|plan| Next::Commit(Box::new(plan)))
            }
        }
    }

    fn seal_summary(&self, target: &Character) -> CharSummary {
        CharSummary {
            id: target.id.0,
            name: target.name.clone(),
            nation: target.nation,
            race: target.race,
            class: target.class,
            level: target.state.level,
            zone: target.state.zone,
            appearance: target.appearance.clone(),
            equipment: self
                .simulation
                .inventory
                .equipment_visible(&target.state.inventory),
        }
    }

    fn send_seal_info(&self, player: &Resident, serial: u64, target: &Character) {
        let state = &target.state;
        let stats = &self.simulation.stats;
        let profile = &self.simulation.inventory;
        player.output.send(
            Role::World,
            ServerMessage::SealInfo(SealInfo {
                serial,
                character: self.seal_summary(target),
                stats: state
                    .stats
                    .iter()
                    .take(16)
                    .map(|stat| cs_proto::StatValue {
                        id: stat.id,
                        value: stat.value,
                    })
                    .collect(),
                free_stat_points: stats.free_stat_points(state).min(u32::from(u16::MAX)) as u16,
                free_skill_points: stats.free_skill_points(state),
                pages: state
                    .skill_points
                    .iter()
                    .filter(|(page, _)| **page != 0)
                    .take(15)
                    .map(|(&page, &points)| SealSkillPage { page, points })
                    .collect(),
                money: state.money,
                places: state
                    .inventory
                    .iter()
                    .filter(|slot| slot.place.area == profile.worn() || profile.is_bag(slot.place.area))
                    .take(128)
                    .map(|slot| SealPlace {
                        pos: wire_place(slot.place),
                        item: slot.item.item,
                        count: slot.item.count,
                        durability: slot.item.durability,
                        state: slot.item.state,
                    })
                    .collect(),
            }),
        );
    }

    fn seal_rule(&self, player: &Resident, item: &ItemInstance, name: &str) -> Option<Value> {
        let catalog = &self.simulation.inventory;
        self.rules.call_override(
            name,
            &[
                player.inventory_rule_view(),
                catalog.item_view(catalog.catalog.resolve(item.item)?, item),
            ],
        )
    }

    fn seal_target_rule(&self, player: &Resident, target: &Character, name: &str) -> Option<Value> {
        if !self.rules.is_scripted(name) {
            return None;
        }
        let view = self
            .simulation
            .stats
            .live_view(target, 0, None, 0, &self.rules, &Default::default())
            .ok()?;
        let target = player_view(target, &view.spawn, &view.rule_stats, GmLevel::Player, "standing");
        self.rules
            .call_override(name, &[player.inventory_rule_view(), target.value()])
    }

    fn seal_allowed(&self, player: &Resident, target: &Character) -> Result<(), Refusal> {
        if let Some(output) = self.seal_target_rule(player, target, "seal_allowed") {
            return script_refusal(&output);
        }
        let (chief, office) = self
            .simulation
            .clans(self.world)
            .map_or((false, false), |clans| clans.seal_roles(target.id));
        if chief {
            return Err(refusal(ItemCode::NotAllowed, "items.seal.leader"));
        }
        // A war office is an `external` clan duty (CSS-010); the nation office is the ruler (WAR-090).
        if office || self.simulation.wars.ruler(self.world, target.nation) == Some(target.id) {
            return Err(refusal(ItemCode::NotAllowed, "items.seal.office"));
        }
        if self
            .simulation
            .session_by_name(self.world, &target.name)
            .is_some()
        {
            return Err((ItemCode::NotAllowed, None));
        }
        if target.state.level < self.simulation.seals.min_level {
            return Err(refusal(ItemCode::Requirements, "items.seal.level"));
        }
        Ok(())
    }

    fn plan_seal(
        &self,
        entity: EntityId,
        request: &Request,
        target: &Character,
        release: Option<u8>,
        enrolment: Option<ServiceSecret>,
    ) -> Result<Plan, Refusal> {
        let account = self.check_seal_request(entity, request, true)?;
        let (at, serial, _) = request.item().ok_or((ItemCode::Stale, None))?;
        let player = self.residents.get(&entity).ok_or((ItemCode::Stale, None))?;
        let profile = &self.simulation.inventory;
        let mut places = from_slots(&player.character.state.inventory);
        let input = places.get(&at).cloned().ok_or((ItemCode::Stale, None))?;
        let target_party = || ItemParty::Character {
            id: target.id,
            name: target.name.clone(),
        };
        let time = now();
        let mut departure = None;
        let (action, money, record, entry) = if let Some(slot) = release {
            if let Some(output) = self.seal_rule(player, &input, "unseal_allowed") {
                script_refusal(&output)?;
            }
            if !profile.can_remove(at, &places) {
                return Err((ItemCode::NotAllowed, None));
            }
            let consumed = take(&mut places, at, serial, 1).map_err(|error| (error.into(), None))?;
            let mut entry = log(
                &player.character,
                ItemLogKind::Unseal,
                Some(consumed),
                0,
                false,
                time,
            );
            entry.to = Some(target_party());
            (
                Action::Release {
                    slot,
                    one_nation: self.simulation.creation.one_nation,
                },
                player.character.state.money,
                None,
                entry,
            )
        } else {
            let cost = self
                .seal_target_rule(player, target, "seal_cost")
                .and_then(|output| {
                    output
                        .as_int()
                        .and_then(|n| u64::try_from(n).ok())
                        .or_else(|| output.as_str()?.parse().ok())
                })
                .unwrap_or(self.simulation.seals.cost);
            let money = player
                .character
                .state
                .money
                .checked_sub(cost)
                .ok_or((ItemCode::NotEnoughMoney, None))?;
            if input.count == 1 && !profile.can_remove(at, &places) {
                return Err((ItemCode::NotAllowed, None));
            }
            take(&mut places, at, serial, 1).map_err(|error| (error.into(), None))?;
            let result = self
                .simulation
                .seals
                .result
                .and_then(|item| profile.catalog.resolve(item))
                .ok_or((ItemCode::Unavailable, None))?;
            let mut item = initial_item(result, time.max(0) as u64);
            item.state = self.simulation.seals.state;
            let context = player.item_player(&self.rules);
            let destination = if input.count == 1
                && profile.exists(at, &places, false)
                && profile.accepts(at, &item, &places, &context)
            {
                at
            } else {
                profile
                    .empty_bag_place(&places, &item, &context)
                    .ok_or((ItemCode::NoSpace, None))?
            };
            places.insert(destination, item.clone());
            check_weight(
                profile.weight(&places, false),
                player.inventory.summary.weight.capacity,
            )
            .map_err(|error| (error.into(), None))?;
            let serials = self
                .simulation
                .serials
                .get(&self.world)
                .ok_or((ItemCode::Other, None))?;
            serials.refill(&self.simulation.storage, self.world);
            item.serial = serials
                .allocate(self.world, 1)
                .map_err(|error| (error.into(), None))?
                .into_iter()
                .next()
                .ok_or((ItemCode::Other, None))?;
            places.insert(destination, item.clone());
            let record = records::record(&self.simulation.stats, item.serial, target);
            let mut entry = log(&player.character, ItemLogKind::Seal, Some(item), cost, true, time);
            entry.related_serial = Some(serial);
            entry.from = Some(target_party());
            // Last, once every refusal has passed: the clan stays reserved until the seal ends.
            departure = self
                .simulation
                .clans(self.world)
                .map(|clans| clans.seal_departure(target.id))
                .transpose()
                .map_err(|code| match code {
                    cs_proto::SocialCode::Busy => (ItemCode::Busy, None),
                    _ => (ItemCode::Other, None),
                })?
                .flatten();
            (
                Action::Seal {
                    name: target.name.clone(),
                    enrolment,
                    departure: departure
                        .as_ref()
                        .and_then(crate::clans::api::SealDeparture::change)
                        .map(Box::new),
                },
                money,
                Some(record),
                entry,
            )
        };
        Ok(Plan {
            transfer: ItemTransfer {
                characters: vec![(
                    player.character.id,
                    ItemHoldings {
                        slots: into_slots(places),
                        money,
                        revision: player.character.state.item_revision,
                    },
                )],
                storage: None,
                log: vec![entry],
                quests: Default::default(),
            },
            change: Change {
                account,
                character: target.id,
                serial: record.as_ref().map_or(serial, |record| record.serial),
                world: self.world,
                action,
            },
            record,
            departure,
        })
    }

    pub(super) fn finish_seal(&mut self, mut commit: Commit, outcome: crate::inventory::ItemOutcome<()>) {
        if let Some(departure) = commit.departure.take() {
            departure.finish(outcome.is_ok());
        }
        if outcome.is_ok() && commit.record.is_some() {
            if let Some(clans) = self.simulation.clans(self.world) {
                clans.sealed_member_left(commit.target);
            }
            if let Some(parties) = self.simulation.parties(self.world) {
                parties.sealed_member_left(commit.target);
            }
        }
        self.reply_seal(
            commit.entity,
            commit.seq,
            commit.done,
            outcome.map_err(|error| (error.into(), None)),
        );
    }

    fn reply_seal(
        &mut self,
        entity: EntityId,
        seq: u16,
        done: oneshot::Sender<()>,
        outcome: Result<(), Refusal>,
    ) {
        let (code, detail) = outcome.err().unwrap_or((ItemCode::Ok, None));
        self.send_item_result(entity, seq, code, detail);
        let _ = done.send(());
    }
}

enum Next {
    Reply,
    Secret(Box<Character>, service::SecretReply),
    Commit(Box<Plan>),
}

struct Plan {
    transfer: ItemTransfer,
    change: Change,
    record: Option<cs_proto::SealRecord>,
    departure: Option<crate::clans::api::SealDeparture>,
}

async fn lookup(
    storage: &StorageHandle,
    account: AccountId,
    world: WorldId,
    target: Option<CharId>,
    serial: Option<u64>,
    read_slots: bool,
) -> Result<Lookup, Refusal> {
    let other = |_| (ItemCode::Other, None);
    let target = if let Some(serial) = serial {
        match storage
            .world_request(WorldRequest::Seal(StoreRequest::BySerial(serial)))
            .map_err(other)?
            .await
            .map_err(|_| (ItemCode::Other, None))?
        {
            WorldResponse::Seal(Response::Character(target)) => target,
            _ => return Err((ItemCode::Other, None)),
        }
    } else {
        target
    };
    let target = if let Some(id) = target.filter(|id| i64::try_from(id.0).is_ok()) {
        storage
            .load_character(id)
            .map_err(other)?
            .await
            .map_err(|_| (ItemCode::Other, None))?
    } else {
        None
    };
    let mut slots = Vec::new();
    if read_slots {
        let summaries = storage
            .list_characters(account, world)
            .map_err(other)?
            .await
            .map_err(|_| (ItemCode::Other, None))?;
        for summary in summaries {
            if let Some(character) = storage
                .load_character(summary.id)
                .map_err(other)?
                .await
                .map_err(|_| (ItemCode::Other, None))?
            {
                slots.push(character);
            }
        }
    }
    Ok(Lookup { target, slots })
}
