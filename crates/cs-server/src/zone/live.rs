use std::collections::BTreeSet;

use cs_proto::entity_state_bits::SITTING;
use cs_proto::{
    ArrivalKind, DisconnectReason, EntityAction, EntityDespawn, EntityDespawnReason, EntityId, EntityKind,
    EntityMove, EntityState, MoveCorrection, MoveInput, MoveMode, Role, SelfStats, ServerMessage, Teleport,
};
use cs_storage::{CharId, GmLevel, ZoneId};
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::time::Instant;

use super::{
    InterestEntity, MovementAudit, Placement, Resident, TransferMovement, Zone, ZoneError,
    entity::{EntityRef, visible_to},
    movement,
    npc::combat,
    warp,
};

impl Zone {
    pub(super) fn refresh_party_flags(&mut self) {
        use cs_proto::entity_state_bits::{IN_PARTY, PARTY_LEADER, RECRUIT_MASK};
        let Some(parties) = self.simulation.parties(self.world) else {
            return;
        };
        let flags = parties.zone_flags(self.residents.values().map(|resident| resident.character.id));
        let mut changed = Vec::new();
        for (player, flags) in self.residents.values_mut().zip(flags) {
            let state = (player.spawn.state & !(IN_PARTY | PARTY_LEADER | RECRUIT_MASK)) | flags;
            if state != player.spawn.state {
                player.spawn.state = state;
                changed.push((player.spawn.id, player.spawn.position));
            }
        }
        for (entity, position) in changed {
            self.publish_state_at(entity, position);
        }
    }

    /// NQS-070 (Q-1667, Q-1669): a player holds each `entities.quest_state_bits` bit while its record of the row's
    /// quest has the row's status, from entering the world (`Stats::project`) and after every record change. Only those
    /// bits change here; the view gets `EntityState`, the player too for its own entity.
    pub(super) fn refresh_quest_bits(&mut self) {
        let bits = &self.simulation.data.quests.state_bits;
        if bits.is_empty() {
            return;
        }
        let mut changed = Vec::new();
        for player in self.residents.values_mut() {
            let state = bits.apply(player.spawn.state, &player.character.state.events.quests);
            if state != player.spawn.state {
                player.spawn.state = state;
                changed.push((player.spawn.id, player.spawn.position));
            }
        }
        for (entity, position) in changed {
            self.publish_state_at(entity, position);
        }
    }

    /// ARCH-082 (Q-2456): the input cap for reports taken for tick period `period`: the per-tick
    /// cap for each period since the last tick run took the reports (at least one), so a run
    /// that covers several periods, because the zone lagged, drops no input for the lag alone
    /// while a flooder is held to the same rate over time.
    fn input_cap_for(&self, period: u64) -> usize {
        let periods = usize::try_from(period.saturating_sub(self.moves_tick).max(1)).unwrap_or(usize::MAX);
        self.simulation.input_cap.saturating_mul(periods)
    }

    pub(super) async fn step(&mut self) {
        let cap = self.input_cap_for(self.tick);
        self.moves_tick = self.moves_tick.max(self.tick);
        let batches: Vec<_> = self
            .residents
            .iter_mut()
            .filter_map(|(&entity, resident)| {
                if resident.frozen || resident.warping || !resident.alive() {
                    return None;
                }
                let reports = resident.inbox.batch(cap, &self.clock);
                (!reports.is_empty()).then_some((entity, reports))
            })
            .collect();
        self.applying_moves = true;
        if !batches.is_empty() {
            self.stealthed = Some(self.stealthed_now());
        }
        for (entity, reports) in batches {
            for input in reports {
                if !self.apply_move(entity, input, MoveSource::Tick).await {
                    break;
                }
            }
        }
        self.stealthed = None;
        self.applying_moves = false;
    }

    /// The players' due moves to the players around them, after [`Self::step`] applied the reports.
    pub(super) fn broadcast_player_moves(&mut self) {
        let interval = self.broadcast_interval();
        // Retain the latest report and flush it on a tick even if the client sends no more.
        let due: Vec<_> = self
            .residents
            .values_mut()
            .filter_map(|resident| resident.take_broadcast(self.tick, interval))
            .collect();
        self.broadcast_moves(due);
    }

    pub(super) fn flush_npc_moves(&mut self) {
        let interval = self.broadcast_interval();
        let mut due = Vec::new();
        self.npcs.pending_moves.retain(|id, message| {
            let Some(npc) = self.npcs.entities.get_mut(id).filter(|npc| npc.alive()) else {
                return false;
            };
            let mut pending = Some(message.clone());
            if let Some(message) = take_due_move(&mut npc.last_broadcast, &mut pending, self.tick, interval) {
                due.push(message);
            }
            pending.is_some()
        });
        self.broadcast_moves(due);
    }

    fn broadcast_interval(&self) -> u64 {
        u64::from(self.hz).div_ceil(u64::from(self.simulation.movement.broadcast_rate))
    }

    /// Sends each due move to the players around its mover, as [`Self::send_entity_update`] to
    /// [`Self::neighbours`] would, but viewer by viewer (SRV-010A): a viewer's moves go to its
    /// connection one after another, and what is the same for every viewer (the mover's region,
    /// visibility and stealth) is looked up once. Each viewer gets the moves it would get mover
    /// by mover, in the same order: the due order, and as one batch (one lock of its queue, one
    /// wake of its connection's writer).
    fn broadcast_moves(&self, due: Vec<EntityMove>) {
        struct Mover {
            id: EntityId,
            region: super::interest::Region,
            invisible: bool,
            stealthed: bool,
            message: ServerMessage,
        }
        let movers: Vec<Mover> = due
            .into_iter()
            .filter_map(|message| {
                let source = self.entity_ref(message.id)?;
                Some(Mover {
                    id: message.id,
                    region: self.regions.at(source.position()),
                    invisible: source.invisible(),
                    stealthed: self.skill_active(message.id, crate::data::skills::StatusState::Stealth),
                    message: ServerMessage::EntityMove(message),
                })
            })
            .collect();
        if movers.is_empty() {
            return;
        }
        let mut queued = 0usize;
        let mut seen = Vec::with_capacity(movers.len());
        let mut batch = Vec::with_capacity(movers.len());
        for (region, viewers) in self.player_regions.members() {
            seen.clear();
            seen.extend(
                movers
                    .iter()
                    .filter(|mover| self.player_regions.within(mover.region, region)),
            );
            for &viewer in viewers {
                let Some(player) = self.residents.get(&viewer).filter(|player| !player.frozen) else {
                    continue;
                };
                for mover in &seen {
                    if mover.id != viewer
                        && visible_to(mover.invisible, player.gm_level)
                        && !self.stealth_interest.contains_key(&(mover.id, viewer))
                        && !(mover.stealthed && self.hidden_from(viewer, mover.id))
                    {
                        batch.push(mover.message.clone());
                    }
                }
                if !batch.is_empty() {
                    queued += batch.len();
                    player.output.send_all(Role::World, std::mem::take(&mut batch));
                }
            }
        }
        self.fanout
            .fetch_add(u64::try_from(queued).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    /// WLD-010: the character has the `stunned` or `rooted` state, or is a member of a chat room.
    pub(super) fn movement_locked(&self, entity: EntityId) -> bool {
        self.skill_active(entity, crate::data::skills::StatusState::Stunned)
            || self.skill_active(entity, crate::data::skills::StatusState::Rooted)
            || self
                .residents
                .get(&entity)
                .is_some_and(|resident| resident.locks.rooted || resident.locks.in_room)
    }

    /// WLD-010 (Q-1592): records the tick a movement lock begins, when the character was not
    /// locked before a change (a status, a chat room, a lock flag) and is now.
    pub(super) fn note_movement_lock(&mut self, entity: EntityId, was_locked: bool) {
        if !was_locked
            && self.movement_locked(entity)
            && let Some(resident) = self.residents.get_mut(&entity)
        {
            resident.lock_started = Some(self.tick);
        }
    }

    /// SRV-003 (Q-1690): before a character leaves the zone (a logout, a return to character
    /// selection, a disconnect, the shutdown's save or a zone change), the move reports still
    /// waiting in its inbox go through the validation a tick runs (stale sequences, speed,
    /// walkability, gates, locks, corrections and anti-cheat strikes), and the accepted ones are
    /// applied, so the save holds where the character stopped. As at a tick, at most
    /// `input_cap` are taken, and none while the character is frozen, warping or dead.
    ///
    /// A zone change that a tick's own move causes takes the character away with the rest of
    /// that tick's reports dropped, as before: the reports waiting then are not applied either.
    pub(super) async fn apply_waiting_moves(&mut self, entity: EntityId) {
        self.apply_moves_early(entity, MoveSource::Leave).await;
    }

    /// ARCH-082 (Q-2329): a request whose check or effect depends on position or movement
    /// ([`super::Command::moves_first`]) first applies the move reports the session sent before
    /// it, as the next tick would apply them (WLD-010, warps and area events included), under
    /// what is left of the tick's cap. So a sit after a stop is judged as stopped, a report sent
    /// before a `SkillCast` never interrupts it (SKS-035), and a `StallOpen` takes the stall's
    /// anchor where the owner stopped (MCS-005). Reports sent after the request still wait.
    pub(super) async fn apply_moves_before_request(&mut self, entity: EntityId) {
        self.apply_moves_early(entity, MoveSource::Request).await;
    }

    async fn apply_moves_early(&mut self, entity: EntityId, source: MoveSource) {
        if self.applying_moves {
            return;
        }
        // Between runs a request's reports count against the next tick's period, or a later
        // one when the request arrived that many periods after this tick was due.
        let period = Duration::from_secs_f64(1.0 / f64::from(self.hz.max(1)));
        let behind = self.request_offset.as_nanos() / period.as_nanos().max(1);
        let cap = self.input_cap_for(
            self.tick
                .saturating_add(1)
                .saturating_add(u64::try_from(behind).unwrap_or(u64::MAX)),
        );
        let Some(resident) = self
            .residents
            .get_mut(&entity)
            .filter(|resident| !resident.frozen && !resident.warping && resident.alive())
        else {
            return;
        };
        let batch = match source {
            MoveSource::Leave => super::input::Batch::Leave,
            MoveSource::Tick | MoveSource::Request => super::input::Batch::Request,
        };
        let reports = resident.inbox.take(cap, &self.clock, batch);
        if reports.is_empty() {
            return;
        }
        self.applying_moves = true;
        for input in reports {
            // Boxed: a zone change applies the waiting reports before it takes the character.
            if !Box::pin(self.apply_move(entity, input, source)).await {
                break;
            }
        }
        self.applying_moves = false;
    }

    async fn apply_move(&mut self, entity: EntityId, input: MoveInput, source: MoveSource) -> bool {
        let lock = self.movement_locked(entity);
        // A leave's reports are judged as the next tick would judge them: one tick period on.
        let now = match source {
            MoveSource::Tick => self.tick_at,
            MoveSource::Leave | MoveSource::Request => {
                self.tick_at + Duration::from_secs_f64(1.0 / f64::from(self.hz.max(1)))
            }
        };
        let Some(resident) = self.residents.get_mut(&entity) else {
            return false;
        };
        let settings = &self.simulation.movement;
        let before = resident.spawn.position;
        let to = input.position;
        let [dx, dz] = [
            f64::from(to[0]) - f64::from(before[0]),
            f64::from(to[2]) - f64::from(before[2]),
        ];
        // Q-1592: within `move.speed_grace` of the lock's start the input is checked as any other.
        let locked = before != to && lock && settings.lock_applies(resident.lock_started, self.tick, self.hz);
        let gm = settings.gm(resident.gm_level.as_u8());
        let factor =
            resident.base_speed * resident.gm_speed * super::skills::factor(resident, "move_speed") as f32;
        resident.movement.set_factor(self.tick, now, factor, settings);
        let previous_mode = resident.movement.mode();
        // Q-1560: which walkability test refused the report, for the correction's log line.
        let mut blocked = "not_walkable";
        let outcome = resident.movement.apply(
            movement::Step {
                settings,
                tick: self.tick,
                now,
                hz: self.hz,
                input: &input,
                distance: dx.hypot(dz),
                gm,
                locked,
            },
            |fall_window_open| {
                if !to.into_iter().all(f32::is_finite) || !input.heading.is_finite() {
                    blocked = "not_finite";
                    return None;
                }
                if gm {
                    return Some(true);
                }
                if self.map.server.data.switches.iter().any(|switch| {
                    switch.gate.is_some_and(|gate| self.closed_gates.contains(&gate))
                        && switch.block.is_some_and(|rect| crosses(rect, before, to))
                }) {
                    blocked = "closed_gate";
                    return None;
                }
                let copies = self.surface_copies.poses(self.tick);
                self.map
                    .walkable_with(before, to, settings.height, fall_window_open, &copies)
            },
        );
        match outcome {
            movement::Outcome::Stale => {
                tracing::debug!(%entity, seq = input.seq, "ignored stale MoveInput");
                return true;
            }
            movement::Outcome::Correct { suspect, refusal } => {
                if let Some(suppressed) = resident.movement.correction_log.admit(self.tick, self.hz) {
                    let reason = match refusal.reason {
                        "not_walkable" => blocked,
                        reason => reason,
                    };
                    tracing::info!(
                        zone = self.map.server.id,
                        %entity,
                        character = resident.character.name.as_str(),
                        seq = input.seq,
                        reason,
                        mode = ?input.mode,
                        distance = dx.hypot(dz),
                        allowed = refusal.allowed,
                        from = ?before,
                        to = ?to,
                        suspect,
                        suppressed,
                        "MoveCorrection sent"
                    );
                }
                if (suspect || tracing::enabled!(tracing::Level::DEBUG))
                    && self
                        .audit
                        .try_send(MovementAudit {
                            id: resident.character.id,
                            world: self.world,
                            zone: self.map.server.id,
                            tick: self.tick,
                            seq: input.seq,
                            claimed_tick: input.tick,
                            suspect,
                        })
                        .is_err()
                {
                    self.clock.dropped_audits.fetch_add(1, Ordering::Relaxed);
                }
                resident.output.send(
                    Role::World,
                    ServerMessage::MoveCorrection(MoveCorrection {
                        seq: input.seq,
                        position: before,
                        heading: resident.spawn.heading,
                    }),
                );
                if suspect && settings.suspect_kick {
                    resident.output.close(DisconnectReason::Kicked);
                    return false;
                }
                return true;
            }
            movement::Outcome::Accepted => {}
        }
        if input.mode != previous_mode {
            // SKS-034 (Q-2289): a new mode ends the client's cast action, and the strike pause with it.
            resident.casts.end_action();
        }

        let stood =
            !resident.locks.in_room && input.mode != MoveMode::Stop && resident.spawn.state & SITTING != 0;
        if stood {
            resident.spawn.state &= !SITTING;
        }
        resident.move_to(to, input.heading);
        resident.pending_move = Some(EntityMove {
            id: entity,
            tick: self.tick as u32,
            position: to,
            heading: input.heading,
            mode: input.mode,
            speed: input.speed,
        });
        let mut warps = Vec::new();
        // A leaving character starts no warp and no area event: it is on its way out.
        if source != MoveSource::Leave && resident.alive() && !resident.locks.in_room {
            warps.extend(self.map.server.data.warps.iter().filter(|warp| {
                resident.character.state.level >= warp.min_level
                    && (warp.nations.is_empty() || warp.nations.contains(&resident.character.nation))
                    && warp.trigger.as_ref().is_some_and(|trigger| {
                        warp::contains(trigger, to) && !warp::contains(trigger, before)
                    })
            }));
        }
        warps.sort_unstable_by_key(|warp| warp.id);
        let destination = warps
            .into_iter()
            .find(|warp| warp::allowed(self, entity, warp, true))
            .map(|warp| warp::destination(warp, input.heading, &mut self.seed));
        if stood {
            // Observers of the departure position see the cleared bit before any despawn.
            self.publish_state_at(entity, before);
        }
        self.cast_moved(entity, &input);
        self.move_interest(entity, before);
        if before != to {
            self.end_statuses(entity, crate::data::skills::StatusEnd::Move);
            if source != MoveSource::Leave {
                self.area_events(entity, before, to);
            }
        }
        // WAR-103 (Q-2410): a walked-into warp area is a warp, which pays the castle entry fee.
        if let Some(destination) = destination
            && self
                .place(entity, destination, super::ZoneEntry::Paid)
                .await
                .is_ok()
        {
            return false;
        }
        true
    }

    /// A placement the war rules check (WAR-020); `entry` says whether it pays the castle entry
    /// fee (WAR-103, Q-2410).
    pub(super) async fn place(
        &mut self,
        entity: EntityId,
        destination: Placement,
        entry: super::ZoneEntry,
    ) -> Result<(), ZoneError> {
        self.place_checked(entity, destination, false, entry).await
    }

    /// A GM's or the war rules' placement: unrestricted, and free (WAR-103, Q-2398).
    pub(super) async fn place_unrestricted(
        &mut self,
        entity: EntityId,
        destination: Placement,
    ) -> Result<(), ZoneError> {
        self.place_checked(entity, destination, true, super::ZoneEntry::Free)
            .await
    }

    pub(super) async fn place_checked(
        &mut self,
        entity: EntityId,
        destination: Placement,
        exempt: bool,
        entry: super::ZoneEntry,
    ) -> Result<(), ZoneError> {
        if !self
            .residents
            .get(&entity)
            .is_some_and(|resident| !resident.frozen)
        {
            return Err(ZoneError::Missing);
        }
        let target = self
            .maps
            .get(&destination.zone)
            .filter(|_| {
                self.simulation
                    .zone_at(self.world, self.target_key(&destination))
                    .is_some_and(|target| target.available())
            })
            .ok_or(ZoneError::Placement)?;
        if !destination.heading.is_finite() || !destination.position.into_iter().all(f32::is_finite) {
            return Err(ZoneError::Placement);
        }
        // ROM-004: room 0 of an event zone refuses ordinary entry; ROM-023: a playing room cannot be left by a
        // warp area or a script's move; a GM's moves are exempt.
        let leaving = self
            .residents
            .get(&entity)
            .is_some_and(|player| self.leaving_refused(player.character.id, &destination));
        if !exempt && (leaving || self.room_zero_closed(&destination)) {
            return Err(ZoneError::Placement);
        }
        let position = target
            .correct_arrival(destination.position, destination.heading)
            .ok_or(ZoneError::Placement)?;
        let destination = Placement {
            position,
            ..destination
        };
        self.place_corrected(entity, destination, exempt, entry).await
    }

    /// Q-2335: place a resident at `zone`'s arrival point for its nation (WLD-097's arrival without a
    /// point: [`Self::zone_arrival`], which already applies the arrival check), unrestricted as a GM
    /// placement is.
    pub(super) async fn place_at_arrival(&mut self, entity: EntityId, zone: ZoneId) -> Result<(), ZoneError> {
        let player = self
            .residents
            .get(&entity)
            .filter(|resident| !resident.frozen)
            .ok_or(ZoneError::Missing)?;
        let (destination, _) = self.zone_arrival(zone, player).ok_or(ZoneError::Placement)?;
        self.place_corrected(entity, destination, true, super::ZoneEntry::Free)
            .await
    }

    /// A GM summon or a deferred one (ZoneReady): a given point or a zone's arrival point.
    pub(super) async fn place_destination(
        &mut self,
        entity: EntityId,
        destination: super::Destination,
    ) -> Result<(), ZoneError> {
        match destination {
            super::Destination::At(placement) => self.place_unrestricted(entity, placement).await,
            super::Destination::Arrival(zone) => self.place_at_arrival(entity, zone).await,
        }
    }

    /// Complete a placement whose point already passed the destination's arrival check (ZON-050).
    async fn place_corrected(
        &mut self,
        entity: EntityId,
        destination: Placement,
        exempt: bool,
        entry: super::ZoneEntry,
    ) -> Result<(), ZoneError> {
        if exempt && self.target_key(&destination) != self.key() {
            // WAR-103 (Q-2398): an unrestricted placement is a GM's or the war rules' move (or a
            // duelist's return): no fee.
            return self
                .transfer_admitted(entity, destination, EntityDespawnReason::Zone, entry, None, None)
                .await;
        }
        self.place_arrival(entity, destination, None, entry).await
    }

    pub(super) async fn place_warp(
        &mut self,
        entity: EntityId,
        destination: Placement,
        result: cs_proto::WarpResult,
        warp_charge: Option<u64>,
        war_place: Option<std::sync::Arc<crate::war::Place>>,
    ) -> Result<(), ZoneError> {
        let reply = Some(super::PlacementReply::Warp(result, warp_charge));
        if self.target_key(&destination) != self.key() {
            // WAR-103 (Q-2394): the zone change closes the item extras and the NPC window only once
            // its checks have passed (`transfer_admitted`).
            return self
                .transfer_admitted(
                    entity,
                    destination,
                    EntityDespawnReason::Zone,
                    super::ZoneEntry::Paid,
                    reply,
                    war_place,
                )
                .await;
        }
        if let Some(player) = self.residents.get_mut(&entity) {
            player.clear_npc_window();
        }
        self.place_arrival(entity, destination, reply, super::ZoneEntry::Paid)
            .await
    }

    /// Complete a placement that already passed the destination's arrival check; `entry` is what
    /// the placement is (WAR-103, Q-2410), passed on to a zone change. Within the zone, as for a
    /// zone change, what can refuse the teleport comes first: a warp's own price is checked, then
    /// the familiar's dismissal (one left beyond the leash) is recorded; only then is a warp's
    /// price taken and its new place written, a free warp's as well (NQS-104, Q-2410, Q-2417), a
    /// returning duelist refilled, and the dismissal published.
    pub(super) async fn place_arrival(
        &mut self,
        entity: EntityId,
        destination: Placement,
        reply: Option<super::PlacementReply>,
        entry: super::ZoneEntry,
    ) -> Result<(), ZoneError> {
        if self.target_key(&destination) != self.key() {
            return self
                .transfer_with_war_admission(entity, destination, reply, entry)
                .await;
        }

        let Placement {
            position, heading, ..
        } = destination;
        let price = warp_price(reply.as_ref());
        if let Some(price) = price {
            self.check_warp_price(entity, price)?;
        }
        let familiar = self.prepare_familiar_teleport(entity, position).await?;
        if is_warp(reply.as_ref()) {
            self.pay_warp_price(entity, destination, price.unwrap_or(0))
                .await?;
        }
        if matches!(entry, super::ZoneEntry::DuelReturn) {
            self.refill_returning_duelist(entity);
        }
        let familiar = self.publish_familiar_teleport(entity, familiar);
        self.leave_room(entity);
        let resident = self.residents.get_mut(&entity).ok_or(ZoneError::Missing)?;
        let before = resident.spawn.position;
        resident.move_to(position, heading);
        // Q-1668: placements and applied moves read the same zone clock.
        resident.movement.place(self.tick, self.tick_at);
        resident.inbox.discard();
        resident.output.send(
            Role::World,
            ServerMessage::Teleport(Teleport { position, heading }),
        );
        if let Some(reply) = reply {
            resident.output.send(Role::World, reply.message());
        }
        resident.pending_move = resident.alive().then_some(EntityMove {
            id: entity,
            tick: self.tick as u32,
            position,
            heading,
            mode: MoveMode::Stop,
            speed: None,
        });
        self.move_interest(entity, before);
        self.lose_npc_target(entity);
        self.protect_war_teleport(entity);
        self.finish_familiar_teleport(entity, familiar);
        Ok(())
    }

    /// A zone change whose arrival point passed its checks. WAR-103 (Q-2394, Q-2398): a zone change
    /// refused for any reason, the castle entry fee included, changes nothing of the character and
    /// costs nothing. The checks that can refuse it come first: detention, a pending item write and,
    /// for an entry that pays it ([`super::ZoneEntry::Paid`]), the fee. Then the familiar's
    /// dismissal record is written (its failure refuses, `FamiliarSave`), then the fee is paid (its
    /// check made again: money gone by then refuses `not_enough_money`, the familiar kept), and a
    /// warp's price taken and its new place written, a free warp's too (Q-2410, Q-2417). Only then
    /// does what leaving the zone ends end, in this order: a respawn's new hp and mp and its last
    /// death, a warp's item extras and NPC window, the companions (`CompanionGone`), the statuses
    /// that end at a zone change, and the removal (stall, chat room, casts, trade, mall, interest).
    pub(super) async fn transfer_admitted(
        &mut self,
        entity: EntityId,
        destination: Placement,
        reason: EntityDespawnReason,
        entry: super::ZoneEntry,
        placement_reply: Option<super::PlacementReply>,
        war_place: Option<std::sync::Arc<crate::war::Place>>,
    ) -> Result<(), ZoneError> {
        let target = self.target_key(&destination);
        // SRV-003 (Q-1690): a zone change is a leave; its save follows the moves already sent. These
        // are the character's own reports, which a refused change applies at the next tick anyway.
        self.apply_waiting_moves(entity).await;
        if let Some(player) = self.residents.get(&entity)
            && self
                .simulation
                .wars
                .detention(self.world, player.character.id)
                .is_some_and(|detain| detain.zone != destination.zone)
        {
            return Err(ZoneError::WarEntry);
        }
        if self
            .residents
            .get(&entity)
            .is_some_and(|player| player.inventory.transfer_pending)
        {
            return Err(ZoneError::InventoryBusy);
        }
        let warp_charge = match &placement_reply {
            Some(super::PlacementReply::Warp(_, charge)) => *charge,
            _ => None,
        };
        // Q-2398, Q-2410: only a warp pays the fee; nothing else is ever refused for it.
        let paid = matches!(entry, super::ZoneEntry::Paid);
        // NQS-104 (Q-2410): a warp's own price is checked here and taken last, with the fee when
        // the change pays one (`pay_castle_entry`), otherwise on its own.
        let own_price = warp_price(placement_reply.as_ref())
            .filter(|_| !(paid && self.simulation.wars.castle_fee_zone(destination.zone)));
        if let Some(price) = own_price {
            self.check_warp_price(entity, price)?;
        }
        if paid {
            let player = self.residents.get(&entity).ok_or(ZoneError::Missing)?;
            self.simulation
                .wars
                .check_castle_entry(
                    self.simulation.clans(self.world),
                    &player.character,
                    destination.zone,
                    warp_charge,
                )
                .map_err(|code| self.castle_fee_refused(entity, code, placement_reply.as_ref()))?;
        }
        // FMS-013, Q-2398: the familiar's dismissal is recorded before the fee is paid and published
        // after it; a record that cannot be written refuses the change (`FamiliarSave`) at no cost.
        let follow_familiar = self.familiar_for_zone_transfer(entity);
        let familiar = self
            .record_owner_familiar_dismissal(entity, cs_proto::CompanionGoneReason::Zone)
            .await?;
        // WAR-103 (Q-2417): a warp's new place is written with its fee, else with its price, else
        // on its own, and only here.
        let mut placed = false;
        if paid {
            let player = self.residents.get(&entity).ok_or(ZoneError::Missing)?;
            let balance = self
                .simulation
                .wars
                .pay_castle_entry(
                    &self.simulation.storage,
                    self.simulation.clans(self.world),
                    &player.character,
                    destination,
                    warp_charge,
                    self.simulation.inventory.companion_area(),
                )
                .await
                .map_err(|code| self.castle_fee_refused(entity, code, placement_reply.as_ref()))?;
            if let Some(balance) = balance {
                self.finish_castle_money(entity, balance, Some(destination));
                placed = true;
            }
        }
        if is_warp(placement_reply.as_ref()) && !placed {
            self.pay_warp_price(entity, destination, own_price.unwrap_or(0))
                .await?;
        }
        // Every check that can refuse the zone change has passed, and the fee and the price are
        // paid: what leaving the zone ends ends now.
        let respawn = match entry {
            super::ZoneEntry::Respawn(arrival) => {
                if let Some(player) = self.residents.get_mut(&entity) {
                    player.respawn_vitals(&arrival);
                }
                Some(*arrival)
            }
            super::ZoneEntry::DuelReturn => {
                self.refill_returning_duelist(entity);
                None
            }
            super::ZoneEntry::Paid | super::ZoneEntry::Free => None,
        };
        if matches!(placement_reply, Some(super::PlacementReply::Warp(..)))
            && let Some(player) = self.residents.get_mut(&entity)
        {
            player.close_item_extras_silently();
            player.clear_npc_window();
        }
        self.finish_owner_companions(entity, cs_proto::CompanionGoneReason::Zone, familiar)
            .await;
        self.end_statuses(entity, crate::data::skills::StatusEnd::ZoneChange);
        let mut removed = self.remove_resident(entity, reason)?;
        removed.close_item_extras_silently();
        removed.character.state.zone = destination.zone;
        removed.character.state.position = destination.position;
        removed.character.state.heading = destination.heading;
        removed.skill_timers.advance(self.tick);
        removed.update_saved_skill_timers(
            &self.simulation.data.skills,
            super::skills::persistence::Clock::sample(self.tick, self.hz),
            self.simulation.skill_cooldowns_persist,
        );
        let gm_revocations = removed.session.begin_transfer(
            removed.character.state.clone(),
            removed.skill_timers,
            removed.regen_clock.depart(self.tick),
        );
        if let Some(parties) = self.simulation.parties(self.world) {
            parties.transferring(removed.character.id);
        }
        let transfer = TransferMovement {
            room: target.room,
            follow_familiar,
            familiar_loot_filter: removed.familiar.filter,
            last_familiar_speech: removed.familiar.last_speech,
            class: removed.character.class,
            previous_inventory: removed.inventory.summary,
            told_durability: removed.inventory.told,
            ended_fortunes: removed.ended_fortunes,
            item_cooldowns: removed.inventory.cooldowns,
            next_trade_ask: removed.inventory.next_trade_ask,
            speed: removed.movement.into_speed(),
            base_speed: removed.base_speed,
            gm_revocations,
            locks: removed.locks,
            protection: removed.protected_until,
            respawn,
            placement_reply,
            _war_place: war_place,
        };
        removed
            .combat
            .send_modify(|state| state.transfer = Some(std::sync::Arc::new(transfer)));
        Ok(())
    }

    /// NQS-104 (Q-2410): a warp's price checked with the other checks of its teleport or zone
    /// change: a purse short of it refuses `money`, as `WarpChoose` does.
    fn check_warp_price(&self, entity: EntityId, price: u64) -> Result<(), ZoneError> {
        let player = self.residents.get(&entity).ok_or(ZoneError::Missing)?;
        if player.character.state.money < price {
            return Err(ZoneError::WarpPrice(cs_proto::WarpCode::Money));
        }
        Ok(())
    }

    /// A zone change refused for the castle entry fee (WAR-103): `not_enough_money` is told to the
    /// character, unless the change is a warp, whose `WarpResult` tells it.
    fn castle_fee_refused(
        &self,
        entity: EntityId,
        code: cs_proto::WkcCode,
        placement_reply: Option<&super::PlacementReply>,
    ) -> ZoneError {
        if code == cs_proto::WkcCode::NotEnoughMoney
            && !matches!(placement_reply, Some(super::PlacementReply::Warp(..)))
            && let Some(player) = self.residents.get(&entity)
        {
            crate::war::fee_refusal().send(&player.output);
        }
        ZoneError::CastleFee(code)
    }

    pub(super) async fn remove(
        &mut self,
        entity: EntityId,
        reason: EntityDespawnReason,
    ) -> Result<Resident, ZoneError> {
        if !self
            .dismiss_owner_companions(entity, cs_proto::CompanionGoneReason::Logout)
            .await
        {
            self.discard_owner_companions(entity);
        }
        self.remove_resident(entity, reason)
    }

    fn remove_resident(
        &mut self,
        entity: EntityId,
        reason: EntityDespawnReason,
    ) -> Result<Resident, ZoneError> {
        self.close_stall(entity);
        self.leave_stall(entity, None);
        self.leave_room(entity);
        self.interrupt_all_casts(entity, cs_proto::SkillInterruptedReason::Zone);
        if reason == EntityDespawnReason::Zone {
            self.cancel_local_trade(entity, cs_proto::TradeReason::Left);
        } else {
            self.cancel_trade(entity, cs_proto::TradeReason::Left);
        }
        self.stash_quest_kills(entity);
        // Answer companion replies still waiting for their vitals before the resident leaves (MSG-093).
        self.release_held_replies(entity);
        let mut removed = self.residents.remove(&entity).ok_or(ZoneError::Missing)?;
        self.room_deaths.remove(&entity);
        self.room_respawn_requests.remove(&entity);
        self.characters.remove(&removed.character.id);
        self.simulation
            .wars
            .war_departed(self.world, self.map.server.id, removed.character.id);
        removed.close_mall(None);
        removed
            .session
            .mall_play
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sampled = None;
        self.mall_work.remove(entity);
        removed.presence.take();
        self.remove_interest(entity, removed.spawn.position, removed.invisible, reason);
        self.lose_npc_target(entity);
        Ok(removed)
    }

    pub(super) fn add_interest(&mut self, entity: EntityId, position: [f32; 3]) {
        self.add_interest_as(entity, position, None);
    }

    /// Adds an entity to the interest index and spawns it to the players around it. `arrival` marks a player
    /// added by `EnterWorld` or `ZoneChange` (ENT-013, WLD-097, Q-1473).
    pub(super) fn add_interest_as(
        &mut self,
        entity: EntityId,
        position: [f32; 3],
        arrival: Option<ArrivalKind>,
    ) {
        let region = self.regions.at(position);
        self.regions.insert(region, entity);
        if self.residents.contains_key(&entity) {
            self.player_regions.insert(region, entity);
        }
        if self.residents.is_empty() {
            return;
        }
        let nearby = self.player_regions.nearby(region, entity);
        if let Some(viewers) = self.bundle_viewers(entity, position) {
            for id in viewers {
                if let Some(player) = self.visible_recipient(id, false) {
                    self.send_bundle_spawn(entity, player.character.id, |msg| {
                        player.output.send(Role::World, msg)
                    });
                }
            }
        } else {
            for viewer in nearby {
                self.spawn_for_viewer_as(entity, viewer, arrival);
            }
        }
    }

    pub(super) fn remove_interest(
        &mut self,
        entity: EntityId,
        position: [f32; 3],
        invisible: bool,
        reason: EntityDespawnReason,
    ) {
        self.unindex(entity, position);
        let nearby = self
            .bundle_viewers(entity, position)
            .unwrap_or_else(|| self.player_regions.nearby(self.regions.at(position), entity));
        for viewer in nearby {
            self.despawn_for_viewer(entity, viewer, invisible, reason);
        }
        for target in self.regions.nearby(self.regions.at(position), entity) {
            self.stealth_interest.remove(&(target, entity));
        }
    }

    pub(super) fn unindex(&mut self, entity: EntityId, position: [f32; 3]) {
        let region = self.regions.at(position);
        self.regions.remove(region, entity);
        self.player_regions.remove(region, entity);
        combat::despawned(entity, self);
    }

    pub(super) fn move_interest(&mut self, entity: EntityId, before: [f32; 3]) {
        self.update_interest(entity, before, false, None);
    }

    /// Respawns `entity` to the players around it; `arrival` is set for a WLD-097 respawn (Q-1473).
    pub(super) fn move_interest_after_respawn(
        &mut self,
        entity: EntityId,
        before: [f32; 3],
        arrival: Option<ArrivalKind>,
    ) {
        self.update_interest(entity, before, true, arrival);
    }

    fn update_interest(
        &mut self,
        entity: EntityId,
        before: [f32; 3],
        respawn: bool,
        arrival: Option<ArrivalKind>,
    ) {
        self.stall_moved(entity, before);
        self.close_distant_loot(entity);
        let Some(source) = self.entity_ref(entity) else {
            return;
        };
        let old = self.regions.at(before);
        let new = self.regions.at(source.position());
        if old == new && !respawn {
            self.refresh_stealth_interest(entity);
            return;
        }
        let invisible = source.invisible();
        let player = self.residents.contains_key(&entity);
        self.regions.remove(old, entity);
        self.regions.insert(new, entity);
        let interest = if player {
            self.player_regions.remove(old, entity);
            self.player_regions.insert(new, entity);
            &self.regions
        } else {
            &self.player_regions
        };
        let previous = interest.nearby(old, entity);
        let now = interest.nearby(new, entity);
        if respawn {
            for &viewer in &previous {
                self.despawn_for_viewer(entity, viewer, invisible, EntityDespawnReason::Left);
            }
        }
        for &id in previous.difference(&now) {
            combat::interest_lost(id, entity, self);
            combat::interest_lost(entity, id, self);
            if !respawn {
                self.despawn_for_viewer(entity, id, invisible, EntityDespawnReason::OutOfRange);
            }
            if let Some(peer) = self.entity_ref(id) {
                self.despawn_for_viewer(id, entity, peer.invisible(), EntityDespawnReason::OutOfRange);
            } else if let Some(mover) = self.visible_recipient(entity, false)
                && self.player_sees_bundle(id, mover)
            {
                mover
                    .output
                    .send(Role::World, despawn(id, EntityDespawnReason::OutOfRange));
            }
        }
        if respawn {
            for &viewer in &now {
                self.spawn_for_viewer_as(entity, viewer, arrival);
            }
        }
        for &id in now.difference(&previous) {
            if !respawn {
                self.spawn_for_viewer(entity, id);
            }
            if let Some(mover) = self.visible_recipient(entity, false) {
                self.send_bundle_spawn(id, mover.character.id, |msg| mover.output.send(Role::World, msg));
                self.spawn_for_viewer(id, entity);
            }
        }
        self.refresh_stealth_interest(entity);
    }

    /// ENT-014: sends `entity`'s spawn again to the players that see it, so that a change only a
    /// spawn carries (an NPC's type, Q-1749) replaces their record in place.
    #[cfg(feature = "test-hooks")]
    pub(super) fn respawn_for_viewers(&mut self, entity: EntityId) {
        for viewer in self.neighbours(entity) {
            if !self.stealth_interest.contains_key(&(entity, viewer)) {
                self.spawn_for_viewer(entity, viewer);
            }
        }
    }

    fn spawn_for_viewer(&mut self, entity: EntityId, viewer: EntityId) {
        self.spawn_for_viewer_as(entity, viewer, None);
    }

    fn spawn_for_viewer_as(&mut self, entity: EntityId, viewer: EntityId, arrival: Option<ArrivalKind>) {
        let Some(source) = self.entity_ref(entity) else {
            return;
        };
        let Some(peer) = self.visible_recipient(viewer, source.invisible()) else {
            return;
        };
        if self.npcs.hidden_corpse(entity) {
            return;
        }
        if self.hidden_from(viewer, entity) {
            self.stealth_interest.insert((entity, viewer), None);
        } else {
            let mut spawn = source.spawn();
            if spawn.kind == EntityKind::Player {
                spawn.arrival = arrival;
            }
            peer.output.send(Role::World, ServerMessage::EntitySpawn(spawn));
            if let Some(message) = self.siege_standing_on_spawn(entity, &peer.character) {
                peer.output.send(Role::World, message);
            }
            if let Some(sign) = self.stall_sign(entity) {
                peer.output.send(Role::World, sign);
            }
            self.spawn_statuses(entity, |message| peer.output.send(Role::World, message));
        }
    }

    fn despawn_for_viewer(
        &mut self,
        entity: EntityId,
        viewer: EntityId,
        invisible: bool,
        reason: EntityDespawnReason,
    ) {
        if self.stealth_interest.remove(&(entity, viewer)) != Some(None)
            && let Some(peer) = self.visible_recipient(viewer, invisible)
        {
            peer.output.send(Role::World, despawn(entity, reason));
        }
    }

    pub(super) fn neighbours(&self, entity: EntityId) -> BTreeSet<EntityId> {
        self.entity_ref(entity).map_or_else(BTreeSet::new, |source| {
            self.player_regions
                .nearby(self.regions.at(source.position()), entity)
        })
    }

    pub(super) fn in_interest(&self, viewer: EntityId, target: EntityId) -> bool {
        if self.npcs.hidden_corpse(target) {
            return false;
        }
        if self.hidden_from(viewer, target) {
            return false;
        }
        let (Some(viewer), Some(target)) = (self.entity_ref(viewer), self.entity_ref(target)) else {
            return false;
        };
        let gm = match &viewer {
            EntityRef::Player(player) => player.gm_level,
            EntityRef::Npc(_) => GmLevel::Player,
        };
        target.visible_to(gm)
            && self.regions.within(
                self.regions.at(viewer.position()),
                self.regions.at(target.position()),
            )
    }

    pub(super) fn interest(&self, entity: EntityId) -> Vec<InterestEntity> {
        self.neighbours(entity)
            .iter()
            .filter_map(|id| {
                let resident = self.residents.get(id)?;
                Some(InterestEntity {
                    char_id: resident.character.id,
                    entity: resident.spawn.id,
                    position: resident.spawn.position,
                    output: resident.presence.as_ref()?.0.clone(),
                    gm_level: resident.gm_level,
                })
            })
            .collect()
    }

    pub(super) fn visible_recipient(&self, viewer: EntityId, invisible: bool) -> Option<&Resident> {
        self.residents
            .get(&viewer)
            .filter(|viewer| !viewer.frozen && visible_to(invisible, viewer.gm_level))
    }

    pub(super) fn send_entity_update(
        &self,
        entity: EntityId,
        viewers: &BTreeSet<EntityId>,
        message: &ServerMessage,
    ) {
        self.send_entity_update_to(entity, viewers, message);
    }

    /// [`Self::send_entity_update`], naming the characters it reached.
    pub(super) fn send_entity_update_to(
        &self,
        entity: EntityId,
        viewers: &BTreeSet<EntityId>,
        message: &ServerMessage,
    ) -> BTreeSet<CharId> {
        let mut reached = BTreeSet::new();
        if let Some(source) = self.entity_ref(entity) {
            let mut queued = 0;
            for &viewer in viewers {
                if !self.stealth_interest.contains_key(&(entity, viewer))
                    && !self.hidden_from(viewer, entity)
                    && let Some(player) = self.visible_recipient(viewer, source.invisible())
                {
                    player.output.send(Role::World, message.clone());
                    reached.insert(player.character.id);
                    queued += 1;
                }
            }
            self.fanout.fetch_add(queued, Ordering::Relaxed);
        }
        reached
    }

    pub(super) fn set_invisible(&mut self, character: CharId, invisible: bool) -> Result<(), ZoneError> {
        let resident = self.resident_mut(character)?;
        if resident.gm_level < GmLevel::GameMaster {
            return Err(ZoneError::Missing);
        }
        if std::mem::replace(&mut resident.invisible, invisible) != invisible {
            let entity = resident.spawn.id;
            let session = resident.session.clone();
            let mut live = session.live();
            self.visibility_for_players(entity, !invisible);
            live.gm.invisible = invisible;
        }
        Ok(())
    }

    fn visibility_for_players(&mut self, entity: EntityId, visible: bool) {
        for viewer in self.neighbours(entity) {
            if self
                .residents
                .get(&viewer)
                .is_some_and(|player| !visible_to(true, player.gm_level))
            {
                if visible {
                    self.spawn_for_viewer(entity, viewer);
                } else {
                    self.despawn_for_viewer(entity, viewer, false, EntityDespawnReason::Left);
                    combat::interest_lost(viewer, entity, self);
                }
            }
        }
    }

    pub(super) fn set_gm_level(&mut self, character: CharId, level: GmLevel) -> Result<(), ZoneError> {
        let (tick, now) = (self.tick, self.tick_at);
        let resident = self.resident_mut(character)?;
        let previous = std::mem::replace(&mut resident.gm_level, level);
        let demoted = previous >= GmLevel::GameMaster && level < GmLevel::GameMaster;
        let reveal = demoted && std::mem::take(&mut resident.invisible);
        let entity = resident.spawn.id;
        let session = resident.session.clone();
        let mut live = session.live();
        if demoted {
            resident.gm_speed = 1.0;
            let factor = resident.base_speed * super::skills::factor(resident, "move_speed") as f32;
            resident.movement.revoke_speed(tick, now, factor);
            resident.inbox.discard();
            resident.send_stats();
        }
        if reveal {
            self.visibility_for_players(entity, true);
        }
        if visible_to(true, level) != visible_to(true, previous) {
            for id in self.neighbours(entity) {
                if self.residents.get(&id).is_some_and(|player| player.invisible) {
                    if visible_to(true, level) {
                        self.spawn_for_viewer(id, entity);
                    } else {
                        self.despawn_for_viewer(id, entity, false, EntityDespawnReason::Left);
                        combat::interest_lost(entity, id, self);
                    }
                }
            }
        }
        live.gm.set_level(level);
        drop(live);
        self.refresh_stealth_interest(entity);
        Ok(())
    }

    pub(super) fn set_speed_factor(
        &mut self,
        character: CharId,
        factor: f32,
        gm: bool,
    ) -> Result<(), ZoneError> {
        let tick = self.tick;
        let settings = &self.simulation.movement;
        let entity = self.entity(character)?;
        let resident = self
            .residents
            .get_mut(&entity)
            .filter(|r| !r.frozen)
            .ok_or(ZoneError::Missing)?;
        if gm && resident.gm_level < GmLevel::GameMaster {
            return Err(ZoneError::Missing);
        }
        let combined = factor
            * if gm {
                resident.base_speed
            } else {
                resident.gm_speed
            };
        if combined <= 0.0 || !combined.is_finite() {
            return Err(ZoneError::SpeedFactor);
        }
        let combined = combined * super::skills::factor(resident, "move_speed") as f32;
        resident
            .movement
            .set_factor(tick, Instant::now(), combined, settings);
        if gm {
            resident.gm_speed = factor;
            resident.session.live().gm.speed = factor;
            resident.send_stats();
        } else {
            resident.base_speed = factor;
        }
        Ok(())
    }

    pub(super) fn emote(&self, entity: EntityId, action: u16) {
        if let Some(resident) = self.residents.get(&entity)
            && !resident.frozen
            && resident.alive()
            && !resident.movement.moving()
            && resident.spawn.state & SITTING == 0
            && (self.simulation.emotes.is_empty() || self.simulation.emotes.contains(&action))
        {
            self.broadcast_entity_action(EntityAction {
                id: entity,
                action,
                target: None,
            });
        } else {
            tracing::debug!(%entity, action, "ignored unavailable Emote");
        }
    }

    pub(super) fn broadcast_entity_action(&self, action: EntityAction) {
        let entity = action.id;
        let message = ServerMessage::EntityAction(action);
        if let Some(resident) = self.residents.get(&entity) {
            resident.output.send(Role::World, message.clone());
        }
        self.send_entity_update(entity, &self.neighbours(entity), &message);
    }

    pub(super) fn posture(&mut self, entity: EntityId, sitting: bool) {
        if !sitting
            && self
                .residents
                .get(&entity)
                .is_some_and(|player| player.spawn.state & SITTING != 0)
        {
            self.leave_room(entity);
        }
        if let Some(resident) = self.residents.get_mut(&entity)
            && !resident.frozen
            && !resident.movement.moving()
            && resident.alive()
            && sitting != (resident.spawn.state & SITTING != 0)
        {
            resident.spawn.state ^= SITTING;
            let position = resident.spawn.position;
            self.publish_state_at(entity, position);
        } else {
            tracing::debug!(%entity, sitting, "ignored unavailable or redundant Posture");
        }
    }

    pub(super) fn publish_state_at(&self, entity: EntityId, position: [f32; 3]) {
        if let Some(source) = self.entity_ref(entity) {
            let spawn = source.spawn();
            let message = ServerMessage::EntityState(EntityState {
                id: entity,
                hp_pct: spawn.hp_pct,
                state: spawn.state,
            });
            if let Some(resident) = self.residents.get(&entity) {
                resident.output.send(Role::World, message.clone());
            }
            self.send_entity_update(
                entity,
                &self.regions.nearby(self.regions.at(position), entity),
                &message,
            );
        }
    }
}

impl Resident {
    pub(super) fn rederive(&mut self, stats: &crate::world::Stats, rules: &super::Rules) -> bool {
        let Ok(view) = stats.live_view(
            &self.character,
            self.spawn.id,
            self.spawn.form,
            self.spawn.state,
            rules,
            &self.status_effects,
        ) else {
            return false;
        };
        self.install_stats(view);
        true
    }

    pub(super) fn install_stats(&mut self, view: crate::world::CharacterView) {
        self.character.state.hp = view.stats.hp;
        self.character.state.mp = view.stats.mp;
        self.spawn.hp_pct = view.spawn.hp_pct;
        self.spawn.level = self.character.state.level;
        self.stats = view.stats;
        let clan_ranking = self.rule_stats.clan_ranking;
        self.rule_stats = view.rule_stats;
        self.rule_stats.clan_ranking = clan_ranking;
    }

    pub(super) fn spend_mp(&mut self, percent: u8) -> bool {
        let cost = (u64::from(self.stats.mp_max) * u64::from(percent) / 100) as u32;
        let Some(remaining) = self.character.state.mp.min(self.stats.mp_max).checked_sub(cost) else {
            return false;
        };
        if cost > 0 {
            self.character.state.mp = remaining;
            self.publish_snapshot();
            self.send_stats();
        }
        true
    }

    pub(super) fn send_stats(&self) {
        self.send_vitals(None);
    }

    pub(super) fn send_vitals(&self, hp_source: Option<EntityId>) {
        self.session
            .set_party_vitals(crate::world::party::Vitals::new(&self.character, &self.stats));
        let mut stats = self.current_stats();
        stats.hp_source = hp_source;
        stats.attack_interval = self.session.attack_interval_change(stats.attack_interval);
        stats.attack_reach = self.session.attack_reach_change(stats.attack_reach, false);
        stats.attack_centre_limit = self
            .session
            .attack_centre_limit_change(stats.attack_centre_limit, false);
        self.output.send(Role::World, ServerMessage::SelfStats(stats));
    }

    pub(super) fn current_stats(&self) -> SelfStats {
        let mut stats = speed_stats(&self.stats, self.move_speed_stat, self.gm_speed);
        let state = &self.character.state;
        stats.hp = state.hp;
        stats.mp = state.mp.min(stats.mp_max);
        stats.experience = state.experience;
        stats
    }

    fn take_broadcast(&mut self, tick: u64, interval: u64) -> Option<EntityMove> {
        if !self.alive() {
            self.pending_move = None;
            return None;
        }
        take_due_move(&mut self.last_broadcast, &mut self.pending_move, tick, interval)
    }

    pub(super) fn move_to(&mut self, position: [f32; 3], heading: f32) {
        self.spawn.position = position;
        self.spawn.heading = heading;
        self.character.state.position = position;
        self.character.state.heading = heading;
        self.publish_snapshot();
    }
}

/// Whether a placement is a warp's (NQS-104), which writes its new place last (Q-2417).
fn is_warp(reply: Option<&super::PlacementReply>) -> bool {
    matches!(reply, Some(super::PlacementReply::Warp(..)))
}

/// The price a warp's placement takes (NQS-104 `charged`), if any.
fn warp_price(reply: Option<&super::PlacementReply>) -> Option<u64> {
    match reply {
        Some(super::PlacementReply::Warp(_, charge)) => charge.filter(|&price| price != 0),
        _ => None,
    }
}

pub(super) fn speed_stats(base: &SelfStats, move_speed_stat: Option<u16>, factor: f32) -> SelfStats {
    let mut stats = base.clone();
    if let Some(id) = move_speed_stat
        && let Some(speed) = stats.stats.iter_mut().find(|stat| stat.id == id)
    {
        speed.value = (f64::from(speed.value) * f64::from(factor)).round() as i32;
    }
    stats
}

/// Where a move report that [`Zone::apply_move`] judges comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MoveSource {
    /// A tick's batch.
    Tick,
    /// The reports still waiting when the character leaves the zone (SRV-003, Q-1690).
    Leave,
    /// The reports sent before a request that must follow them (ARCH-082, Q-2329; a `StallOpen`,
    /// MCS-005): judged as the next tick would judge them, with its warps and area events.
    Request,
}

fn take_due_move(
    last: &mut Option<u64>,
    pending: &mut Option<EntityMove>,
    tick: u64,
    interval: u64,
) -> Option<EntityMove> {
    if last.is_some_and(|previous| tick - previous < interval) {
        return None;
    }
    let message = pending.take()?;
    *last = Some(tick);
    Some(message)
}

pub(super) fn despawn(id: EntityId, reason: EntityDespawnReason) -> ServerMessage {
    ServerMessage::EntityDespawn(EntityDespawn { id, reason })
}

// Slab test also catches a segment crossing both edges with its endpoints outside.
fn crosses([xmin, zmin, xmax, zmax]: [f32; 4], [x, _, z]: [f32; 3], [a, _, b]: [f32; 3]) -> bool {
    let inside = |x, z| (xmin..=xmax).contains(&x) && (zmin..=zmax).contains(&z);
    if inside(x, z) && inside(a, b) {
        return false;
    }
    let mut start = 0.0_f64;
    let mut end = 1.0_f64;
    for (from, to, min, max) in [(x, a, xmin, xmax), (z, b, zmin, zmax)] {
        if from == to {
            if !(min..=max).contains(&from) {
                return false;
            }
        } else {
            let delta = f64::from(to) - f64::from(from);
            let (low, high) = (
                (f64::from(min) - f64::from(from)) / delta,
                (f64::from(max) - f64::from(from)) / delta,
            );
            start = start.max(low.min(high));
            end = end.min(low.max(high));
        }
    }
    start <= end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wld_011_flushes_the_latest_report_at_the_tick_limit() {
        let report = |tick, mode| EntityMove {
            id: 1,
            tick,
            position: [tick as f32, 0.0, 0.0],
            heading: 0.0,
            mode,
            speed: None,
        };
        let mut last = None;
        let mut pending = Some(report(7, MoveMode::Run));
        assert_eq!(take_due_move(&mut last, &mut pending, 7, 2).unwrap().tick, 7);
        pending = Some(report(8, MoveMode::Run));
        assert!(take_due_move(&mut last, &mut pending, 8, 2).is_none());
        pending = Some(report(8, MoveMode::Stop));
        let sent = take_due_move(&mut last, &mut pending, 9, 2).unwrap();
        assert_eq!((sent.tick, sent.mode), (8, MoveMode::Stop));
        assert!(pending.is_none());
    }

    #[test]
    fn gm_002_speed_scales_only_the_move_speed_stat_in_self_stats() {
        let stat = |id, value| cs_proto::StatValue { id, value };
        let base = SelfStats {
            hp: 10,
            hp_max: 10,
            mp: 5,
            mp_max: 5,
            stats: vec![stat(1, 30), stat(19, 40), stat(20, 7)],
            experience: 0,
            hp_source: None,
            attack_interval: None,
            attack_reach: None,
            attack_centre_limit: None,
        };
        let scaled = speed_stats(&base, Some(19), 2.5);
        assert_eq!(scaled.stats, [stat(1, 30), stat(19, 100), stat(20, 7)]);
        assert_eq!(speed_stats(&base, None, 2.5), base);
        assert_eq!(speed_stats(&base, Some(21), 2.5), base);
    }

    /// WAR-054: a closed gate's `block` rectangle refuses a move whose straight segment from the
    /// last accepted position to the reported one crosses the rectangle's boundary: entering,
    /// leaving or passing through it, along an axis or diagonally; a segment wholly inside,
    /// wholly beside it or stopping short does not cross.
    #[test]
    fn war_054_a_move_crosses_a_gate_block_when_its_segment_meets_the_boundary() {
        let block = [4.0, 3.0, 5.0, 5.0];
        let at = |x: f32, z: f32| [x, 0.0, z];
        for (from, to, crossing) in [
            // Along x, through the block; stopping short of it; from inside out.
            (at(3.0, 4.0), at(6.0, 4.0), true),
            (at(1.0, 4.0), at(3.9, 4.0), false),
            (at(4.5, 4.0), at(7.0, 4.0), true),
            // Along z, through it; beside it; stopping short of it from below.
            (at(4.5, 1.0), at(4.5, 7.0), true),
            (at(6.0, 1.0), at(6.0, 7.0), false),
            (at(4.5, -1.0), at(4.5, 2.9), false),
            // Wholly inside.
            (at(4.2, 4.0), at(4.8, 4.5), false),
            // Diagonals through it, ending in it, and passing by its corners.
            (at(3.0, 2.5), at(6.0, 6.0), true),
            (at(2.0, 1.0), at(7.0, 6.0), true),
            (at(0.5, 0.5), at(4.5, 4.5), true),
            (at(6.0, 6.0), at(4.6, 4.6), true),
            (at(3.0, 2.0), at(4.4, 6.5), false),
            (at(2.0, 6.0), at(3.0, 1.0), false),
            (at(3.5, 6.6), at(6.6, 3.5), false),
        ] {
            assert_eq!(crosses(block, from, to), crossing, "{from:?} -> {to:?}");
        }
    }
}
