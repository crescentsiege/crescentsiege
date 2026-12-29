//! Item-bound familiars and temporary guards (FMS-020 to FMS-130).

mod behaviour;
mod data;
mod gm;
mod loot;
mod progress;
mod requests;

pub(super) use data::{Settings, Stats};
pub(crate) use gm::Gm;
pub(crate) use requests::Request;

use std::collections::BTreeMap;
use std::sync::PoisonError;
use tokio::time::Instant;

use cs_proto::{
    CompanionGone, CompanionGoneReason, CompanionInfo, CompanionRole, CompanionVitals, EntityDespawnReason,
    EntityId, FamiliarRecords, ItemDetail, Role, ServerMessage, SkillCode, Stance,
};
use cs_storage::{FamiliarRecord, FamiliarWrite, InventorySlot, ItemPlace};

use crate::data::skills::FamiliarAction;
use crate::inventory::from_slots;
use crate::login::now;

use super::npc::navigation::distance;
use super::{Resident, Zone, ZoneError, skills::casting::Failure};
use data::{Kind, stance, stance_name};

/// A familiar whose dismissal record is written but not yet published
/// ([`Zone::record_owner_familiar_dismissal`]).
pub(super) struct RecordedDismissal {
    familiar: EntityId,
    record: Option<FamiliarRecord>,
}

#[derive(Clone, Default)]
pub(super) struct Owner {
    pub(super) records: BTreeMap<u64, FamiliarRecord>,
    pub(super) area: Option<u8>,
    pub(super) active: Option<EntityId>,
    pub(super) last_speech: Option<Instant>,
    pub(super) filter: Option<cs_proto::FamiliarLootFilter>,
    /// Replies waiting for the `CompanionVitals` their request changed (MSG-093 order under MSG-097's cap).
    pub(super) held_replies: Vec<ServerMessage>,
}

impl Owner {
    pub(super) fn new(
        area: Option<u8>,
        records: Vec<FamiliarRecord>,
        filter: Option<cs_proto::FamiliarLootFilter>,
        last_speech: Option<Instant>,
    ) -> Self {
        Self {
            area,
            records: records.into_iter().map(|r| (r.serial, r)).collect(),
            filter,
            last_speech,
            ..Self::default()
        }
    }
}

pub(super) struct Companion {
    pub(super) kind: u16,
    pub(super) role: CompanionRole,
    /// The record's name (familiars), empty for a guard: its window, rules and GM lines use it.
    pub(super) name: String,
    /// The name its `EntitySpawn` carries (FMS-030, MSG-009A): `name`, or empty with `familiars.entity_name` =
    /// `template`, so that the client shows its template's name (Q-2243).
    pub(super) entity_name: String,
    pub(super) stance: Stance,
    pub(super) stats: Stats,
    serial: Option<u64>,
    expires: Option<u64>,
    hold: [f32; 3],
    satiety_due: u64,
    flush_due: u64,
    last_target: Option<EntityId>,
    /// The vitals the owner holds (from `CompanionInfo` or the last `CompanionVitals`).
    vitals_shown: Option<CompanionVitals>,
    /// The tick of the last `CompanionVitals` sent; MSG-097 spaces sends at least 250 ms apart.
    vitals_sent: Option<u64>,
    regen_credit: [f64; 2],
    loot: loot::Trip,
}

pub(super) type Cooldowns = BTreeMap<u64, (Instant, super::skills::persistence::LiveTimers)>;

pub(super) struct State {
    corpses: BTreeMap<EntityId, u64>,
    revive_at: BTreeMap<u64, u64>,
}

impl State {
    pub(super) fn new() -> Self {
        Self {
            corpses: BTreeMap::new(),
            revive_at: BTreeMap::new(),
        }
    }
}

pub(super) fn detail(text: &str) -> ItemDetail {
    ItemDetail {
        text: text.to_owned(),
        args: Vec::new(),
    }
}

fn refusal(code: SkillCode, text: &str) -> Failure {
    Failure {
        code,
        detail: Some(detail(text)),
    }
}

pub(super) fn record_messages(
    records: impl IntoIterator<Item = cs_proto::FamiliarRecord>,
    full: bool,
    removed: &[u64],
) -> Vec<ServerMessage> {
    let records: Vec<_> = records.into_iter().collect();
    let chunks = records
        .len()
        .div_ceil(256)
        .max(removed.len().div_ceil(64))
        .max(usize::from(full));
    (0..chunks)
        .map(|index| {
            ServerMessage::FamiliarRecords(FamiliarRecords {
                full: full && index == 0,
                records: records
                    .get(index * 256..)
                    .unwrap_or_default()
                    .iter()
                    .take(256)
                    .cloned()
                    .collect(),
                removed: removed
                    .get(index * 64..)
                    .unwrap_or_default()
                    .iter()
                    .take(64)
                    .copied()
                    .collect(),
            })
        })
        .collect()
}

impl Resident {
    pub(super) fn worn_familiar(&self, slot: Option<u8>, worn: u8) -> Option<&FamiliarRecord> {
        let place = ItemPlace {
            area: worn,
            index: slot?.into(),
        };
        let serial = self
            .character
            .state
            .inventory
            .iter()
            .find(|slot| slot.place == place)?
            .item
            .serial;
        self.familiar.records.get(&serial)
    }
}

impl Zone {
    pub(super) fn active_familiar(&self, owner: EntityId) -> Option<EntityId> {
        let active = self.residents.get(&owner)?.familiar.active?;
        self.npcs
            .entities
            .get(&active)
            .is_some_and(|npc| npc.alive())
            .then_some(active)
    }

    pub(super) fn companion_owner(&self, id: EntityId) -> Option<EntityId> {
        self.npcs.entities.get(&id)?.owner
    }

    pub(super) fn send_companion(&self, owner: EntityId, message: ServerMessage) {
        if let Some(player) = self.residents.get(&owner) {
            player.output.send(Role::World, message);
        }
    }

    pub(super) fn validate_familiar_effect(
        &self,
        owner: EntityId,
        action: FamiliarAction,
    ) -> Result<(), Failure> {
        if action == FamiliarAction::Dismiss {
            return self
                .active_familiar(owner)
                .map(|_| ())
                .ok_or_else(|| refusal(SkillCode::NotAllowed, "familiars.none"));
        }
        self.summon_record(owner).map(|_| ())
    }

    fn summon_record(&self, owner: EntityId) -> Result<&FamiliarRecord, Failure> {
        let config = &self.simulation.familiars;
        let player = self.residents.get(&owner).ok_or(SkillCode::NotAllowed)?;
        let record = player
            .worn_familiar(config.slot, self.simulation.inventory.worn())
            .ok_or_else(|| refusal(SkillCode::NotAllowed, "familiars.none_worn"))?;
        if !config.zones.is_empty() && !config.zones.contains(&self.map.server.id) {
            return Err(refusal(SkillCode::NotAllowed, "familiars.zone_refused"));
        }
        let resting = self.companions.revive_at.get(&record.serial).map_or_else(
            || {
                record
                    .died_at
                    .is_some_and(|died| (now().saturating_sub(died) as f64) < config.revive_delay)
            },
            |&until| self.tick < until,
        );
        if resting {
            return Err(refusal(SkillCode::NotAllowed, "familiars.resting"));
        }
        if self
            .active_familiar(owner)
            .and_then(|id| self.npcs.entities.get(&id)?.companion.as_ref()?.serial)
            == Some(record.serial)
        {
            return Err(SkillCode::Already.into());
        }
        Ok(record)
    }

    pub(super) fn validate_guard_effect(&self, owner: EntityId, kind: u16) -> Result<(), Failure> {
        let config = &self.simulation.familiars;
        if !self.residents.contains_key(&owner)
            || !config
                .kinds
                .get(&kind)
                .is_some_and(|kind| kind.role == CompanionRole::Guard)
        {
            return Err(SkillCode::NotAllowed.into());
        }
        let guards = self
            .npcs
            .entities
            .values()
            .filter(|npc| {
                npc.owner == Some(owner)
                    && npc.alive()
                    && npc
                        .companion
                        .as_ref()
                        .is_some_and(|companion| companion.role == CompanionRole::Guard)
            })
            .count();
        if guards >= config.guards_max {
            return Err(refusal(SkillCode::Already, "guards.limit"));
        }
        Ok(())
    }

    pub(in crate::zone) fn familiar_effect_dismissal(
        &self,
        owner: EntityId,
        action: FamiliarAction,
    ) -> Option<(EntityId, CompanionGoneReason)> {
        let id = self.active_familiar(owner)?;
        match action {
            FamiliarAction::Dismiss => Some((id, CompanionGoneReason::Dismissed)),
            FamiliarAction::Summon
                if self.live_record(id)?.serial != self.summon_record(owner).ok()?.serial =>
            {
                Some((id, CompanionGoneReason::Replaced))
            }
            FamiliarAction::Summon => None,
        }
    }

    pub(super) async fn summon_familiar(&mut self, owner: EntityId, already_replaced: bool) {
        let Ok(record) = self.summon_record(owner).cloned() else {
            return;
        };
        let Some(kind) = self.simulation.familiars.kinds.get(&record.kind) else {
            return;
        };
        if kind.role != CompanionRole::Familiar {
            return;
        }
        let places = if let Some(area) = self.simulation.inventory.companion_area() {
            let Ok(read) = self.simulation.storage.load_familiar_places(record.serial, area) else {
                return;
            };
            let Ok(places) = read.await else { return };
            places
        } else {
            Vec::new()
        };
        let replaced = self.active_familiar(owner);
        if let Some(id) = replaced
            && !self.dismiss_companion(id, CompanionGoneReason::Replaced).await
        {
            return;
        }
        self.spawn_companion(
            owner,
            record.kind,
            Some(record),
            None,
            already_replaced || replaced.is_some(),
            places,
        );
    }

    pub(super) fn summon_guard(&mut self, owner: EntityId, kind: u16, duration: f32) {
        if self.validate_guard_effect(owner, kind).is_ok() {
            self.spawn_companion(
                owner,
                kind,
                None,
                (duration >= 0.0).then_some(duration),
                false,
                Vec::new(),
            );
        }
    }

    fn spawn_companion(
        &mut self,
        owner: EntityId,
        kind_id: u16,
        record: Option<FamiliarRecord>,
        duration: Option<f32>,
        replaced: bool,
        places: Vec<InventorySlot>,
    ) {
        let simulation = self.simulation.clone();
        let config = &simulation.familiars;
        let Some(kind) = config.kinds.get(&kind_id) else {
            return;
        };
        let Some(definition) = simulation.data.npc(kind.template) else {
            return;
        };
        // MSG-009A (Q-964): only a named familiar carries a name; a guard's is empty, and the client shows its
        // template's name. The server never sends a string ID there.
        let name = record.as_ref().map_or_else(String::new, |r| r.name.clone());
        // FMS-030 (Q-2243): with `familiars.entity_name` = `template` the entity carries no literal name, so the
        // client shows its template's; the familiar's own messages keep the record's name.
        let entity_name = if config.entity_name_template {
            String::new()
        } else {
            name.clone()
        };
        let level = record.as_ref().map_or(definition.template.level, |r| r.level);
        let previous_stance = record.as_ref().and_then(|r| r.stance.as_deref()).and_then(stance);
        let stance = previous_stance
            .filter(|stance| kind.stances.contains(stance))
            .unwrap_or(kind.stance);
        let stats = self
            .companion_stats(kind, level, &places)
            .unwrap_or_else(|| kind.stats(definition, level, [0, 0]));
        let serial = record.as_ref().map(|r| r.serial);
        let [hp, mp] = record.as_ref().map_or([stats.hp, stats.mp], |r| {
            let hp = if r.hp == 0 {
                (u64::from(stats.hp) * u64::from(config.revive_hp) / 100).max(1) as u32
            } else {
                r.hp.min(stats.hp)
            };
            [hp, r.mp.min(stats.mp)]
        });
        let position = self.companion_position(owner);
        // SKS-034 (Q-2534): a guard a landing at its fire summons counts its time from the fire's
        // own moment.
        let expires = duration.map(|seconds| {
            self.tick.saturating_add(super::skills::ticks_from(
                self.landing_moment,
                seconds.into(),
                self.hz,
            ))
        });
        let companion = Companion {
            kind: kind_id,
            role: kind.role,
            name: name.clone(),
            entity_name,
            stance,
            stats: stats.clone(),
            serial,
            expires,
            hold: position,
            satiety_due: self.tick.saturating_add(u64::from(self.hz) * 60),
            flush_due: self
                .tick
                .saturating_add(super::skills::ticks(config.flush, self.hz)),
            last_target: None,
            vitals_shown: None,
            vitals_sent: None,
            regen_credit: [0.0; 2],
            loot: loot::Trip::default(),
        };
        let Some(id) = self.spawn_companion_npc(owner, definition, level, [hp, mp], companion) else {
            return;
        };
        if let Some(record) = &record {
            let saved = simulation
                .familiar_cooldowns
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&record.serial);
            if let Some((time, mut timers)) = saved {
                let elapsed = self.tick_at.saturating_duration_since(time).as_secs_f64();
                timers.advance((elapsed * f64::from(self.hz)) as u64);
                timers.rebase(self.tick);
                if let Some(npc) = self.npcs.entities.get_mut(&id) {
                    npc.skill_timers = timers;
                    self.npcs.status_owners.insert(id);
                    self.may_be_stealthed(id);
                }
            }
            if let Some(player) = self.residents.get_mut(&owner) {
                player.familiar.active = Some(id);
                if let Some(current) = player.familiar.records.get_mut(&record.serial) {
                    current.hp = hp;
                    current.mp = mp;
                    current.summon_at_login = false;
                }
            }
            self.publish_companion_places(owner, places);
        }
        // CompanionInfo carries the vitals, so the next CompanionVitals is sent only when one changes.
        if let Some(c) = self
            .npcs
            .entities
            .get_mut(&id)
            .and_then(|npc| npc.companion.as_mut())
        {
            c.vitals_shown = Some(CompanionVitals {
                id,
                hp,
                hp_max: stats.hp,
                mp,
                mp_max: stats.mp,
                satiety: record.as_ref().map(|r| r.satiety),
            });
        }
        self.send_companion(
            owner,
            ServerMessage::CompanionInfo(CompanionInfo {
                id,
                role: kind.role,
                kind: kind_id,
                serial,
                name,
                level,
                stance,
                stances: kind.stances.clone(),
                hp,
                hp_max: stats.hp,
                mp,
                mp_max: stats.mp,
                satiety: record.as_ref().map(|r| r.satiety),
                progress: record.as_ref().map(|r| self.familiar_progress(r)),
                attack: stats.attack,
                defence: stats.defence,
                resists: stats.resists,
                expires: duration.map(|seconds| seconds.ceil() as u32),
                replaced,
            }),
        );
        self.send_familiar_cooldowns(id);
    }

    fn companion_dismissal_write(&self, id: EntityId, reason: CompanionGoneReason) -> Option<FamiliarWrite> {
        let npc = self.npcs.entities.get(&id)?;
        let companion = npc.companion.as_ref()?;
        let places = self.companion_places(npc.owner?);
        let mut record = self.live_record(id)?.clone();
        record.hp = npc.vitals.hp;
        record.mp = npc.vitals.mp;
        record.stance = Some(stance_name(companion.stance).to_owned());
        record.summon_at_login = reason == CompanionGoneReason::Logout;
        record.has_contents = !places.is_empty();
        Some(FamiliarWrite {
            record,
            unique_name: false,
            places: Some(places),
        })
    }

    fn publish_dismissed_record(&mut self, id: EntityId, record: FamiliarRecord) {
        if let Some(owner) = self.companion_owner(id) {
            let serial = record.serial;
            if let Some(player) = self.residents.get_mut(&owner) {
                player.familiar.records.insert(serial, record);
            }
            self.send_owner_record(owner, serial);
        }
    }

    pub(in crate::zone) async fn save_companion_dismissal(
        &mut self,
        id: EntityId,
        reason: CompanionGoneReason,
    ) -> Result<Option<FamiliarRecord>, ZoneError> {
        let Some(change) = self.companion_dismissal_write(id, reason) else {
            return Ok(None);
        };
        let record = change.record.clone();
        if !self.write_familiar(change).await {
            return Err(ZoneError::FamiliarSave);
        }
        Ok(Some(record))
    }

    pub(super) async fn dismiss_companion(&mut self, id: EntityId, reason: CompanionGoneReason) -> bool {
        let Ok(record) = self.save_companion_dismissal(id, reason).await else {
            return false;
        };
        self.publish_companion_dismissal(id, reason, record);
        true
    }

    pub(in crate::zone) fn publish_companion_dismissal(
        &mut self,
        id: EntityId,
        reason: CompanionGoneReason,
        record: Option<FamiliarRecord>,
    ) {
        if let Some(record) = record {
            self.publish_dismissed_record(id, record);
        }
        self.finish_companion_dismissal(id, reason);
    }

    fn finish_companion_dismissal(&mut self, id: EntityId, reason: CompanionGoneReason) {
        let Some(owner) = self.companion_owner(id) else {
            return;
        };
        let serial = self
            .npcs
            .entities
            .get(&id)
            .and_then(|npc| npc.companion.as_ref())
            .and_then(|companion| companion.serial);
        if serial.is_some()
            && let Some(player) = self.residents.get_mut(&owner)
        {
            player.familiar.active = None;
        }
        self.interrupt_all_casts(id, cs_proto::SkillInterruptedReason::Zone);
        if let Some(serial) = serial
            && let Some(timers) = self
                .npcs
                .entities
                .get_mut(&id)
                .and_then(|npc| npc.skill_timers.detach_cooldowns(self.tick))
        {
            let mut cooldowns = self
                .simulation
                .familiar_cooldowns
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            cooldowns.retain(|_, (time, _)| self.tick_at.saturating_duration_since(*time).as_secs() < 86_400);
            cooldowns.insert(serial, (self.tick_at, timers));
        }
        self.send_companion(
            owner,
            ServerMessage::CompanionGone(CompanionGone { id, serial, reason }),
        );
        if serial.is_some() {
            self.publish_companion_places(owner, Vec::new());
        }
        if reason == CompanionGoneReason::Died {
            let corpse_ticks = super::skills::ticks(self.simulation.familiars.corpse_time, self.hz);
            self.companions
                .corpses
                .insert(id, self.tick.saturating_add(corpse_ticks));
        } else {
            self.despawn_companion_npc(id, EntityDespawnReason::Left);
        }
    }

    fn owner_companions_to_dismiss(&self, owner: EntityId, reason: CompanionGoneReason) -> Vec<EntityId> {
        let config = &self.simulation.familiars;
        self.npcs
            .entities
            .values()
            .filter_map(|npc| {
                let companion = npc.companion.as_ref()?;
                let dismiss = reason != CompanionGoneReason::OwnerDied
                    || match companion.role {
                        CompanionRole::Familiar => config.familiar_dismiss_on_death,
                        CompanionRole::Guard => config.guard_dismiss_on_death,
                    };
                (npc.owner == Some(owner) && dismiss && !self.companions.corpses.contains_key(&npc.id))
                    .then_some(npc.id)
            })
            .collect()
    }

    pub(super) async fn dismiss_owner_companions(
        &mut self,
        owner: EntityId,
        reason: CompanionGoneReason,
    ) -> bool {
        let Ok(familiar) = self.record_owner_familiar_dismissal(owner, reason).await else {
            return false;
        };
        self.finish_owner_companions(owner, reason, familiar).await;
        true
    }

    /// The storage half of [`Self::dismiss_owner_companions`]: the dismissal record (FMS-013) of
    /// the owner's familiar, if it is one that `reason` dismisses, written and nothing else done:
    /// nothing is sent and the familiar stays until [`Self::finish_owner_companions`]. `Err` when
    /// the record cannot be written. A zone change writes it before it pays the castle entry fee
    /// (WAR-103, Q-2398), so a refused change keeps the familiar.
    pub(super) async fn record_owner_familiar_dismissal(
        &mut self,
        owner: EntityId,
        reason: CompanionGoneReason,
    ) -> Result<Option<RecordedDismissal>, ZoneError> {
        let ids = self.owner_companions_to_dismiss(owner, reason);
        let Some(familiar) = self.active_familiar(owner).filter(|id| ids.contains(id)) else {
            return Ok(None);
        };
        let record = self.save_companion_dismissal(familiar, reason).await?;
        Ok(Some(RecordedDismissal { familiar, record }))
    }

    /// The visible half of [`Self::dismiss_owner_companions`]: the recorded familiar's dismissal
    /// published (`CompanionGone`), then every other companion of the owner that `reason`
    /// dismisses, dismissed.
    pub(super) async fn finish_owner_companions(
        &mut self,
        owner: EntityId,
        reason: CompanionGoneReason,
        familiar: Option<RecordedDismissal>,
    ) {
        if let Some(RecordedDismissal { familiar, record }) = familiar {
            self.publish_companion_dismissal(familiar, reason, record);
        }
        for id in self.owner_companions_to_dismiss(owner, reason) {
            if self.companion_owner(id).is_some() {
                self.dismiss_companion(id, reason).await;
            }
        }
    }

    pub(super) fn discard_owner_companions(&mut self, owner: EntityId) {
        for id in self.owner_companions_to_dismiss(owner, CompanionGoneReason::Logout) {
            self.despawn_companion_npc(id, EntityDespawnReason::Left);
        }
    }

    pub(in crate::zone) fn companion_places(&self, owner: EntityId) -> Vec<InventorySlot> {
        let Some(area) = self.simulation.inventory.companion_area() else {
            return Vec::new();
        };
        self.residents
            .get(&owner)
            .into_iter()
            .flat_map(|player| player.character.state.inventory.iter())
            .filter(|slot| slot.place.area == area)
            .cloned()
            .collect()
    }

    fn publish_companion_places(&mut self, owner: EntityId, places: Vec<InventorySlot>) {
        let Some(area) = self.simulation.inventory.companion_area() else {
            return;
        };
        let profile = &self.simulation.inventory;
        let Some(player) = self.residents.get_mut(&owner) else {
            return;
        };
        let previous = player.character.state.inventory.clone();
        let mut slots: Vec<_> = previous
            .iter()
            .filter(|slot| slot.place.area != area)
            .cloned()
            .collect();
        slots.extend(places);
        slots.sort_by_key(|slot| slot.place);
        player.character.state.inventory = slots.into();
        player.publish_inventory(
            profile,
            &self.rules,
            &previous,
            cs_proto::InventoryReason::Companion,
            None,
        );
    }

    pub(in crate::zone) fn send_owner_record(&self, owner: EntityId, serial: u64) {
        let Some(record) = self
            .residents
            .get(&owner)
            .and_then(|p| p.familiar.records.get(&serial))
        else {
            return;
        };
        for message in record_messages([self.wire_familiar_record(record)], false, &[]) {
            self.send_companion(owner, message);
        }
    }
}

impl Zone {
    pub(super) async fn familiar_records(&self, holder: cs_storage::CharId) -> Vec<FamiliarRecord> {
        let Ok(read) = self.simulation.storage.load_familiars(holder) else {
            return Vec::new();
        };
        match read.await {
            Ok(records) => records,
            Err(error) => {
                tracing::warn!(%holder, %error, "could not read familiar records");
                Vec::new()
            }
        }
    }

    pub(super) async fn restore_familiar(&mut self, owner: EntityId, first: bool, following: Option<u64>) {
        if self
            .residents
            .get(&owner)
            .filter(|player| player.alive())
            .and_then(|p| p.worn_familiar(self.simulation.familiars.slot, self.simulation.inventory.worn()))
            .is_some_and(|r| {
                (first && self.simulation.familiars.summon_at_login && r.summon_at_login)
                    || following == Some(r.serial)
            })
        {
            self.summon_familiar(owner, false).await;
        }
    }

    pub(super) fn familiar_for_zone_transfer(&self, owner: EntityId) -> Option<u64> {
        if !self.simulation.familiars.follow_zone {
            return None;
        }
        self.active_familiar(owner)
            .and_then(|id| self.live_record(id))
            .map(|r| r.serial)
    }

    /// The storage half of a teleport's familiar dismissal: the dismissal record (FMS-013) of a
    /// familiar the teleport leaves beyond the leash, written and nothing else done; `Err`
    /// (`FamiliarSave`) refuses the teleport. [`Self::publish_familiar_teleport`] sends it once the
    /// teleport's other checks and its warp price have passed (WAR-103, NQS-104, Q-2410).
    pub(super) async fn prepare_familiar_teleport(
        &mut self,
        owner: EntityId,
        destination: [f32; 3],
    ) -> Result<Option<RecordedDismissal>, ZoneError> {
        let player = self.residents.get(&owner).ok_or(ZoneError::Missing)?;
        let config = &self.simulation.familiars;
        let Some(familiar) = self
            .active_familiar(owner)
            .filter(|_| distance(player.spawn.position, destination) > config.leash)
        else {
            return Ok(None);
        };
        let record = self
            .save_companion_dismissal(familiar, CompanionGoneReason::Zone)
            .await?;
        Ok(Some(RecordedDismissal { familiar, record }))
    }

    /// The visible half of [`Self::prepare_familiar_teleport`]: the recorded dismissal published
    /// (`CompanionGone`); the places a following familiar is summoned again with after the
    /// teleport ([`Self::finish_familiar_teleport`]).
    pub(super) fn publish_familiar_teleport(
        &mut self,
        owner: EntityId,
        dismissal: Option<RecordedDismissal>,
    ) -> Option<Vec<InventorySlot>> {
        let RecordedDismissal { familiar, record } = dismissal?;
        let follows = self.simulation.familiars.follow_zone
            && self.residents.get(&owner).is_some_and(|player| player.alive());
        let places = follows.then(|| self.companion_places(owner));
        self.publish_companion_dismissal(familiar, CompanionGoneReason::Zone, record);
        places
    }

    pub(super) fn finish_familiar_teleport(&mut self, owner: EntityId, places: Option<Vec<InventorySlot>>) {
        if let Some(places) = places
            && let Ok(record) = self.summon_record(owner).cloned()
        {
            self.spawn_companion(owner, record.kind, Some(record), None, false, places);
        }
        let ids: Vec<_> = self
            .npcs
            .entities
            .values()
            .filter(|npc| npc.owner == Some(owner) && npc.alive())
            .map(|npc| npc.id)
            .collect();
        for id in ids {
            self.leash_companion(id);
        }
    }

    pub(in crate::zone) fn validate_familiar_cast(
        &self,
        id: EntityId,
        skill: &crate::data::skills::Skill<'_>,
    ) -> Result<(), Failure> {
        if skill.caster != crate::data::skills::Caster::Familiar {
            return Err(refusal(SkillCode::NotAllowed, "familiars.not_familiar_skill"));
        }
        let record = self
            .live_record(id)
            .ok_or_else(|| refusal(SkillCode::NotAllowed, "familiars.none"))?;
        if u32::from(record.level) < u32::from(skill.required)
            || (!skill.familiar_kinds.is_empty()
                && !skill.familiar_kinds.iter().any(|kind| kind == record.kind))
        {
            return Err(SkillCode::NotKnown.into());
        }
        if self.hungry_refuses(id) {
            return Err(refusal(SkillCode::State, "familiars.hungry"));
        }
        Ok(())
    }
}

impl Zone {
    pub(super) fn loot_supply_places(&self, owner: EntityId) -> Vec<ItemPlace> {
        let Some(player) = self.residents.get(&owner) else {
            return Vec::new();
        };
        let Some(condition) = &self.simulation.familiars.loot_supply else {
            return Vec::new();
        };
        let context = player.item_player(&self.rules);
        self.companion_places(owner)
            .iter()
            .filter(|slot| {
                self.simulation
                    .inventory
                    .matches_condition(condition, &slot.item, &context)
            })
            .map(|slot| slot.place)
            .collect()
    }

    pub(super) fn has_loot_supply(&self, owner: EntityId) -> bool {
        !self.loot_supply_places(owner).is_empty()
    }

    pub(in crate::zone) async fn consume_familiar_cast_item(
        &mut self,
        id: EntityId,
        owner: EntityId,
        item: u32,
        count: u32,
    ) -> Result<(), Failure> {
        let Some(player) = self.residents.get(&owner) else {
            return Err(SkillCode::NoItem.into());
        };
        if player.inventory.transfer_pending {
            return Err(SkillCode::Busy.into());
        }
        let old = player.character.state.inventory.clone();
        let profile = &self.simulation.inventory;
        let (places, removed) = profile
            .familiar_take_number(&from_slots(&old), item, count)
            .map_err(|_| SkillCode::NoItem)?;
        if from_slots(&old)
            .iter()
            .any(|(place, old)| player.inventory.place_locked(*place) && places.get(place) != Some(old))
        {
            return Err(SkillCode::Busy.into());
        }
        let audit = removed
            .into_iter()
            .map(|item| {
                crate::inventory::log(
                    &player.character,
                    cs_storage::ItemLogKind::Skill,
                    Some(item),
                    0,
                    false,
                    now(),
                )
            })
            .collect();
        let mut record = self.live_record(id).cloned().ok_or(SkillCode::NotAllowed)?;
        let held = crate::inventory::into_slots(places.clone())
            .into_iter()
            .filter(|slot| Some(slot.place.area) == profile.companion_area())
            .collect::<Vec<_>>();
        record.has_contents = !held.is_empty();
        let write = FamiliarWrite {
            record,
            unique_name: false,
            places: Some(held),
        };
        self.commit_familiar_inventory(owner, places, write, audit, cs_proto::InventoryReason::Use)
            .await
            .map_err(|_| SkillCode::Other)?;
        self.refresh_companion_equipment(id);
        Ok(())
    }
}

impl crate::inventory::FamiliarItem for Owner {
    fn value(
        &self,
        item: &cs_storage::ItemInstance,
        key: &str,
    ) -> Option<cs_profile::items::condition::Value<'_>> {
        let record = self.records.get(&item.serial)?;
        let number = match key {
            "level" => record.level,
            "kind" => record.kind,
            "satiety" => record.satiety,
            _ => return None,
        };
        Some(cs_profile::items::condition::Value::Int(number.into()))
    }

    fn has_contents(&self, item: &cs_storage::ItemInstance) -> bool {
        self.records
            .get(&item.serial)
            .is_some_and(|record| record.has_contents)
    }

    fn summoned(&self) -> bool {
        self.active.is_some()
    }
}

impl Zone {
    pub(in crate::zone) fn familiar_kind_item(&self, id: u16) -> Option<u32> {
        self.simulation
            .familiars
            .kinds
            .get(&id)
            .filter(|k| k.role == CompanionRole::Familiar)?
            .item
    }

    pub(in crate::zone) fn familiar_limit_reached(&self, player: &Resident) -> bool {
        let max = self.simulation.familiars.max_per_character;
        max != 0 && player.familiar.records.len() >= max
    }

    pub(in crate::zone) fn familiar_name(&self, owner: EntityId, name: &str) -> Result<String, &'static str> {
        use cs_formats::strings::player::{NameRule, NameUse};
        let rules = &self.simulation.familiars;
        let name = NameRule::normalize(name);
        if name.is_empty()
            || name.len() > rules.name_max
            || !name.chars().all(|c| {
                if rules.name_ascii {
                    c.is_ascii_alphanumeric()
                } else {
                    c.is_alphanumeric()
                }
            })
            || rules.name_filter.is_blocked(NameUse::Familiar, &name)
        {
            return Err("familiars.name_invalid");
        }
        if self.rules.is_scripted("familiar_name_ok")
            && let Ok(Some(owner)) = self.entity_view(owner)
            && let Some(result) = self.rules.call_override(
                "familiar_name_ok",
                &[owner.value(), cs_script::Value::Str(name.clone())],
            )
            && result
                .field("code")
                .is_some_and(|code| code.as_str() != Some("ok"))
        {
            return Err("familiars.name_invalid");
        }
        Ok(name)
    }

    /// A new record of `kind` named `name`, as hatching (FMS-100) and `familiarmake` (FMS-130) create it.
    pub(in crate::zone) fn make_familiar_record(
        &self,
        holder: cs_storage::CharId,
        kind: u16,
        name: String,
    ) -> Option<FamiliarWrite> {
        new_record(
            &self.simulation.familiars,
            &self.rules,
            &self.simulation.data,
            &self.simulation.inventory,
            (holder, kind, name, 1),
        )
    }

    pub(in crate::zone) fn familiar_name_is_unique(&self) -> bool {
        self.simulation.familiars.unique_names
    }
}

/// FMS-100's new record of `kind` named `name` at `level` (1 for hatching and `familiarmake`): experience 0,
/// satiety `familiars.satiety_start`, hp and mp the maxima [`progress::companion_stats`] gives at that level with
/// empty places, no stance, held by `holder`, serial 0 (the caller sets the item's). `None` for a kind
/// `companion_kinds` does not hold, a level outside 1 to its `level_max`, or a template without its NPC row.
fn new_record(
    config: &Settings,
    rules: &super::rules::Rules,
    data: &crate::data::ServerData,
    inventory: &crate::inventory::InventoryProfile,
    (holder, kind, name, level): (cs_storage::CharId, u16, String, u16),
) -> Option<FamiliarWrite> {
    let definition = config.kinds.get(&kind)?;
    if !(1..=definition.level_max).contains(&level) {
        return None;
    }
    let stats = progress::companion_stats(rules, data, inventory, definition, level, &[])?;
    Some(FamiliarWrite {
        record: FamiliarRecord {
            serial: 0,
            kind,
            name_key: cs_storage::fold_name(&name),
            name,
            level,
            experience: 0,
            satiety: config.satiety_start,
            hp: stats.hp,
            mp: stats.mp,
            stance: None,
            holder: Some(holder),
            created_at: now(),
            died_at: None,
            summon_at_login: false,
            has_contents: false,
        },
        unique_name: config.unique_names,
        places: None,
    })
}

/// [`crate::content::ContentBundle::familiar_record`]: [`new_record`] with the zone's settings, rule host, NPC
/// data and item catalog built from `content` as a zone builds them, for a familiar kind (role `familiar`).
pub(crate) fn seed_record(
    content: &crate::content::ContentBundle,
    holder: cs_storage::CharId,
    kind: u16,
    name: &str,
    level: u16,
) -> Option<FamiliarWrite> {
    let config = Settings::load(content);
    if config.kinds.get(&kind)?.role != CompanionRole::Familiar {
        return None;
    }
    let rules = super::rules::Rules::new(content.zone_rules.as_deref()?).ok()?;
    new_record(
        &config,
        &rules,
        &content.server_data,
        &content.inventory,
        (holder, kind, name.to_owned(), level),
    )
}

impl Zone {
    pub(in crate::zone) fn send_familiar_cooldowns(&self, id: EntityId) {
        let Some(owner) = self.companion_owner(id) else {
            return;
        };
        let Some(npc) = self.npcs.entities.get(&id) else {
            return;
        };
        let mut cooldowns = npc.skill_timers.full_cooldowns(self.hz);
        if !cooldowns.entries.is_empty() {
            cooldowns.full = false;
            self.send_companion(owner, ServerMessage::Cooldowns(cooldowns));
        }
    }
}

impl Zone {
    pub(in crate::zone) async fn refresh_familiar_records(&mut self, owner: EntityId, show: &[u64]) {
        let Some(player) = self.residents.get(&owner) else {
            return;
        };
        let Ok(read) = self.simulation.storage.load_familiars(player.character.id) else {
            return;
        };
        let Ok(loaded) = read.await else { return };
        let mut records: BTreeMap<_, _> = loaded.into_iter().map(|r| (r.serial, r)).collect();
        if let Some(active) = self.active_familiar(owner)
            && let Some(record) = self.live_record(active).cloned()
        {
            records.insert(record.serial, record);
        }
        let Some(player) = self.residents.get_mut(&owner) else {
            return;
        };
        let previous = std::mem::replace(&mut player.familiar.records, records);
        let Some(player) = self.residents.get(&owner) else {
            return;
        };
        let removed: Vec<_> = previous
            .keys()
            .filter(|serial| !player.familiar.records.contains_key(serial))
            .copied()
            .collect();
        let updates = player
            .familiar
            .records
            .values()
            .filter(|record| show.contains(&record.serial) || !previous.contains_key(&record.serial))
            .map(|record| self.wire_familiar_record(record));
        for message in record_messages(updates, false, &removed) {
            self.send_companion(owner, message);
        }
    }
}

impl Zone {
    pub(in crate::zone) fn familiar_places_write(
        &self,
        id: EntityId,
        places: &crate::inventory::Places,
    ) -> Option<FamiliarWrite> {
        let area = self.simulation.inventory.companion_area()?;
        let mut record = self.live_record(id)?.clone();
        let places: Vec<_> = places
            .iter()
            .filter(|(place, _)| place.area == area)
            .map(|(&place, item)| InventorySlot {
                place,
                item: item.clone(),
            })
            .collect();
        record.has_contents = !places.is_empty();
        Some(FamiliarWrite {
            record,
            places: Some(places),
            unique_name: false,
        })
    }

    pub(in crate::zone) fn publish_removed_familiar_records(&mut self, owner: EntityId, serials: &[u64]) {
        if let Some(player) = self.residents.get_mut(&owner) {
            for serial in serials {
                player.familiar.records.remove(serial);
            }
        }
        for message in record_messages(std::iter::empty(), false, serials) {
            self.send_companion(owner, message);
        }
    }

    pub(in crate::zone) async fn persist_familiar_holdings(
        &self,
        owner: EntityId,
        remaining: &crate::inventory::Places,
        money: u64,
        log: Vec<cs_storage::ItemLogEntry>,
        familiar: Option<FamiliarWrite>,
    ) -> Result<u64, cs_proto::ItemCode> {
        use cs_proto::ItemCode;
        use cs_storage::ItemHoldings;
        let player = self.residents.get(&owner).ok_or(ItemCode::Stale)?;
        let revision = player.character.state.item_revision;
        let area = self.simulation.inventory.companion_area();
        let slots = crate::inventory::into_slots(remaining.clone())
            .into_iter()
            .filter(|slot| Some(slot.place.area) != area)
            .collect();
        let write = self
            .simulation
            .storage
            .commit_character_items(
                player.character.id,
                ItemHoldings {
                    slots,
                    money,
                    revision,
                },
                log,
                familiar,
            )
            .map_err(|_| ItemCode::Other)?;
        write.await.map_err(|error| {
            tracing::warn!(%error, "could not save familiar holdings");
            ItemCode::Other
        })?;
        Ok(revision + 1)
    }

    pub(in crate::zone) async fn persist_familiar_item_removal(
        &mut self,
        owner: EntityId,
        serial: u64,
        remaining: &crate::inventory::Places,
        money: u64,
        log: Vec<cs_storage::ItemLogEntry>,
    ) -> Result<(), cs_proto::ItemCode> {
        let revision = self
            .persist_familiar_holdings(owner, remaining, money, log, None)
            .await?;
        if let Some(id) = self
            .active_familiar(owner)
            .filter(|&id| self.live_record(id).is_some_and(|record| record.serial == serial))
        {
            self.finish_companion_dismissal(id, CompanionGoneReason::Unequipped);
        }
        if let Some(player) = self.residents.get_mut(&owner) {
            player.character.state.item_revision = revision;
            player.familiar.records.remove(&serial);
        }
        for message in record_messages(std::iter::empty(), false, &[serial]) {
            self.send_companion(owner, message);
        }
        Ok(())
    }
}

#[cfg(test)]
impl Companion {
    /// A live familiar with the given strike stats, for rule view tests outside this module.
    pub(in crate::zone) fn for_view_tests(name: &str, attack: u32, defence: u32, resists: Vec<u16>) -> Self {
        Self {
            kind: 1,
            role: CompanionRole::Familiar,
            name: name.to_owned(),
            entity_name: name.to_owned(),
            stance: Stance::Assist,
            stats: data::Stats {
                hp: 100,
                mp: 10,
                attack,
                defence,
                resists,
                attack_range: None,
                attack_interval: 2.0,
                search_range: 10.0,
                speed: 5.0,
            },
            serial: None,
            expires: None,
            hold: [0.0; 3],
            satiety_due: 0,
            flush_due: 0,
            last_target: None,
            vitals_shown: None,
            vitals_sent: None,
            regen_credit: [0.0; 2],
            loot: loot::Trip::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(serial: u64) -> cs_proto::FamiliarRecord {
        cs_proto::FamiliarRecord {
            serial,
            kind: 1,
            name: format!("Pet{serial}"),
            level: 1,
            progress: 0,
            satiety: 5_000,
        }
    }

    type Shape = (bool, Vec<u64>, Vec<u64>);

    /// Each chunk as (full, record serials, removed serials).
    fn shape(messages: &[ServerMessage]) -> Vec<Shape> {
        messages
            .iter()
            .map(|message| match message {
                ServerMessage::FamiliarRecords(chunk) => {
                    assert!(chunk.records.len() <= 256 && chunk.removed.len() <= 64);
                    (
                        chunk.full,
                        chunk.records.iter().map(|r| r.serial).collect(),
                        chunk.removed.clone(),
                    )
                }
                other => panic!("expected FamiliarRecords, got {other:?}"),
            })
            .collect()
    }

    #[test]
    fn t_msg_67_msg_095_records_split_at_the_record_and_removal_bounds() {
        let first: Vec<u64> = (1..=256).collect();
        let rest: Vec<u64> = (257..=300).collect();

        // A full snapshot of 300 records: two messages, and only the first sets `full`.
        let full = record_messages((1..=300).map(record), true, &[]);
        assert_eq!(
            shape(&full),
            [(true, first.clone(), vec![]), (false, rest.clone(), vec![])]
        );
        // Exactly at the record bound: one message.
        let bound = record_messages((1..=256).map(record), true, &[]);
        assert_eq!(shape(&bound), [(true, first.clone(), vec![])]);

        // A partial update never sets `full`, in any chunk.
        let partial = record_messages((1..=300).map(record), false, &[]);
        assert_eq!(shape(&partial), [(false, first, vec![]), (false, rest, vec![])]);

        // Removals split at 64; records and removals share the chunks.
        let removed: Vec<u64> = (1_000..1_130).collect();
        let mixed = record_messages((1..=3).map(record), false, &removed);
        assert_eq!(
            shape(&mixed),
            [
                (false, vec![1, 2, 3], removed[..64].to_vec()),
                (false, vec![], removed[64..128].to_vec()),
                (false, vec![], removed[128..].to_vec()),
            ]
        );
        let exact = record_messages(std::iter::empty(), false, &removed[..64]);
        assert_eq!(shape(&exact), [(false, vec![], removed[..64].to_vec())]);

        // No familiar items: one empty full list; an empty partial update sends nothing.
        let empty = record_messages(std::iter::empty(), true, &[]);
        assert_eq!(shape(&empty), [(true, vec![], vec![])]);
        assert!(record_messages(std::iter::empty(), false, &[]).is_empty());
    }
}
