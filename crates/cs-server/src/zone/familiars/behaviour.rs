use cs_proto::{
    CompanionGoneReason, CompanionTarget, CompanionVitals, EntityDespawnReason, EntityId, EntityMove,
    MoveMode, ServerMessage, Stance,
};

use super::{Zone, distance};
use crate::zone::npc::{State, combat};

fn offset([x, y, z]: [f32; 3], heading: f32, [right, forward]: [f32; 2]) -> [f32; 3] {
    let (sin, cos) = heading.sin_cos();
    [
        x + cos * right + sin * forward,
        y,
        z - sin * right + cos * forward,
    ]
}

impl Zone {
    pub(in crate::zone) fn companion_position(&self, owner: EntityId) -> [f32; 3] {
        let Some(player) = self.residents.get(&owner) else {
            return [0.0; 3];
        };
        let origin = player.spawn.position;
        let desired = offset(
            origin,
            player.spawn.heading,
            [0.0, -self.simulation.familiars.spawn_offset],
        );
        let [x, _, z] = desired;
        if self.simulation.data.is_npc_walkable(self.map.server.id, [x, z]) {
            self.map.ground_point(desired).unwrap_or(origin)
        } else {
            origin
        }
    }

    pub(in crate::zone) fn publish_companion_target(&mut self, id: EntityId) {
        let target = self.companion_target(id);
        let Some(npc) = self.npcs.entities.get_mut(&id) else {
            return;
        };
        let (Some(owner), Some(companion)) = (npc.owner, npc.companion.as_mut()) else {
            return;
        };
        if std::mem::replace(&mut companion.last_target, target) != target {
            self.send_companion(
                owner,
                ServerMessage::CompanionTarget(CompanionTarget { id, target }),
            );
        }
    }

    pub(in crate::zone) fn leash_companion(&mut self, id: EntityId) {
        let Some(owner) = self.companion_owner(id) else {
            return;
        };
        let Some(heading) = self.residents.get(&owner).map(|p| p.spawn.heading) else {
            return;
        };
        let position = self.companion_position(owner);
        self.set_companion_target(id, None);
        if let Some(companion) = self
            .npcs
            .entities
            .get_mut(&id)
            .and_then(|npc| npc.companion.as_mut())
        {
            companion.hold = position;
        }
        self.move_companion_npc(EntityMove {
            id,
            tick: self.tick as u32,
            position,
            heading,
            mode: MoveMode::Stop,
            speed: None,
        });
    }

    pub(in crate::zone) fn think_companion(&mut self, id: EntityId) -> bool {
        let Some(npc) = self.npcs.entities.get(&id) else {
            return false;
        };
        let (Some(owner_id), Some(companion)) = (npc.owner, npc.companion.as_ref()) else {
            return false;
        };
        let Some(owner) = self.residents.get(&owner_id) else {
            return false;
        };
        let config = &self.simulation.familiars;
        let owner_position = owner.spawn.position;
        let position = npc.position;
        let stance = companion.stance;
        let hold = companion.hold;
        let Some(kind) = config.kinds.get(&companion.kind) else {
            return false;
        };
        if distance(position, owner_position) > config.leash {
            self.leash_companion(id);
            return false;
        }
        if npc.casts.main_active()
            || npc.state == State::Fainting
            || self.skill_active(id, crate::data::skills::StatusState::Stunned)
        {
            return true;
        }
        if self.companion_target(id).is_some() {
            return true;
        }
        let radius = f64::from(companion.stats.search_range);
        if matches!(stance, Stance::Guard | Stance::Hold) && radius > 0.0 {
            let centre = if stance == Stance::Hold {
                hold
            } else {
                owner_position
            };
            let pick = self
                .npcs
                .entities
                .keys()
                .chain(self.residents.keys())
                .filter_map(|&other| {
                    let candidate = self.entity_ref(other)?;
                    let d = distance(candidate.position(), centre);
                    (d <= radius
                        && self.companion_search_candidate(npc, &candidate)
                        && self.companion_may_target(id, other))
                    .then_some((d, other))
                })
                .min_by(|(a, a_id), (b, b_id)| a.total_cmp(b).then(a_id.cmp(b_id)));
            if let Some((_, target)) = pick {
                self.set_companion_target(id, Some(target));
                return true;
            }
        }
        if self.looting(id) || self.tick < self.companion_step_due(id) {
            return false;
        }
        let owner_speed = owner.movement.current_speed(&self.simulation.movement);
        let destination = match stance {
            Stance::Hide | Stance::Watch | Stance::Rest => return false,
            Stance::Hold => hold,
            Stance::Formation => offset(owner_position, owner.spawn.heading, config.formation_offset),
            _ if distance(position, owner_position) > f64::from(kind.follow_distance) => {
                offset(owner_position, owner.spawn.heading, [0.0, -kind.follow_distance])
            }
            _ => return false,
        };
        self.walk_companion(id, destination, owner_speed);
        false
    }

    pub(in crate::zone) fn companion_may_target(&self, id: EntityId, target: EntityId) -> bool {
        let Some(owner) = self.companion_owner(id) else {
            return false;
        };
        let Some(player) = self.residents.get(&owner) else {
            return false;
        };
        self.regions
            .nearby(self.regions.at(player.spawn.position), owner)
            .contains(&target)
            && self
                .entity_ref(target)
                .is_some_and(|entity| entity.visible_to(player.gm_level))
            && !self.hidden_from(owner, target)
            && combat::can_strike(self, id, target)
    }

    pub(in crate::zone) fn react_companions(&mut self, attacker: EntityId, target: EntityId) {
        let ids: Vec<_> = self
            .npcs
            .entities
            .values()
            .filter_map(|npc| {
                let c = npc.companion.as_ref()?;
                let owner = npc.owner?;
                if !npc.alive() {
                    return None;
                }
                let protecting_owner = owner == target
                    && matches!(c.stance, Stance::Protect | Stance::Formation | Stance::Guard);
                let protecting_self = npc.id == target
                    && matches!(
                        c.stance,
                        Stance::Loot | Stance::Protect | Stance::Guard | Stance::Watch | Stance::Formation
                    );
                let assists = owner == attacker && c.stance == Stance::Assist;
                let other = if assists {
                    target
                } else if protecting_owner || protecting_self {
                    attacker
                } else {
                    return None;
                };
                (!(self.hungry_refuses(npc.id) && c.stance != Stance::Loot)
                    && self.companion_may_target(npc.id, other))
                .then_some((npc.id, other))
            })
            .collect();
        for (id, target) in ids {
            if self.companion_target(id) != Some(target) {
                self.set_companion_target(id, Some(target));
            }
        }
    }

    pub(in crate::zone) async fn tick_companions(&mut self) {
        let expired: Vec<_> = self
            .companions
            .corpses
            .iter()
            .filter_map(|(&id, &due)| (due <= self.tick).then_some(id))
            .collect();
        for id in expired {
            self.companions.corpses.remove(&id);
            self.despawn_companion_npc(id, EntityDespawnReason::Died);
        }
        let ids: Vec<_> = self
            .npcs
            .entities
            .values()
            .filter(|npc| npc.companion.is_some() && npc.alive())
            .map(|npc| npc.id)
            .collect();
        for id in ids {
            let Some(npc) = self.npcs.entities.get(&id) else {
                continue;
            };
            let (Some(owner), Some(c)) = (npc.owner, npc.companion.as_ref()) else {
                continue;
            };
            if c.expires.is_some_and(|due| due <= self.tick) {
                self.dismiss_companion(id, CompanionGoneReason::Expired).await;
                continue;
            }
            let mut record = self.live_record(id).cloned();
            if let Some(record) = record.as_mut() {
                let current = self
                    .residents
                    .get(&owner)
                    .and_then(|player| {
                        player.worn_familiar(self.simulation.familiars.slot, self.simulation.inventory.worn())
                    })
                    .map(|r| r.serial);
                if current != Some(record.serial) {
                    self.dismiss_companion(id, CompanionGoneReason::Unequipped).await;
                    continue;
                }
                let minute = u64::from(self.hz) * 60;
                let minutes = if self.tick >= c.satiety_due {
                    (self.tick - c.satiety_due) / minute + 1
                } else {
                    0
                };
                let flush_due = self.tick >= c.flush_due;
                if minutes != 0 {
                    let loss = minutes.saturating_mul(u64::from(self.simulation.familiars.satiety_decay));
                    record.satiety = record
                        .satiety
                        .saturating_sub(u16::try_from(loss).unwrap_or(u16::MAX));
                }
                if minutes != 0 || flush_due {
                    record.hp = npc.vitals.hp;
                    record.mp = npc.vitals.mp;
                    record.stance = Some(super::stance_name(c.stance).into());
                    let places = flush_due.then(|| self.companion_places(owner));
                    if let Some(places) = &places {
                        record.has_contents = !places.is_empty();
                    }
                    if let Some(npc) = self.npcs.entities.get_mut(&id)
                        && let Some(c) = &mut npc.companion
                    {
                        c.satiety_due = c.satiety_due.saturating_add(minutes.saturating_mul(minute));
                    }
                    if let Some(player) = self.residents.get_mut(&owner) {
                        player.familiar.records.insert(record.serial, record.clone());
                    }
                    if let Some(places) = places {
                        let write = cs_storage::FamiliarWrite {
                            record: record.clone(),
                            places: Some(places),
                            unique_name: false,
                        };
                        if self.write_familiar(write).await
                            && let Some(c) = self
                                .npcs
                                .entities
                                .get_mut(&id)
                                .and_then(|npc| npc.companion.as_mut())
                        {
                            c.flush_due = self.tick.saturating_add(super::super::skills::ticks(
                                self.simulation.familiars.flush,
                                self.hz,
                            ));
                        }
                    }
                    if minutes != 0 {
                        self.send_owner_record(owner, record.serial);
                    }
                }
            }
            self.tick_companion_loot(owner, id).await;
            self.regenerate_companion(id);
            self.publish_companion_target(id);
            self.publish_companion_vitals(id);
        }
        self.release_stale_held_replies();
    }

    fn regenerate_companion(&mut self, id: EntityId) {
        let non_combat = self.companion_target(id).is_none();
        let Some(npc) = self.npcs.entities.get_mut(&id) else {
            return;
        };
        let Some(c) = &mut npc.companion else { return };
        let config = &self.simulation.familiars;
        let Some(kind) = config.kinds.get(&c.kind) else {
            return;
        };
        if !non_combat
            || npc
                .last_combat
                .is_some_and(|last| self.tick.saturating_sub(last) < u64::from(self.hz) * 10)
        {
            c.regen_credit = [0.0; 2];
            return;
        }
        let factor = if c.stance == Stance::Rest {
            config.rest_factor
        } else {
            1.0
        };
        let hp = f64::from(kind.regen) * factor / f64::from(self.hz);
        let mp = hp * f64::from(npc.vitals.mp_max) / f64::from(npc.vitals.hp_max.max(1));
        let [hp, mp] = std::array::from_fn(|index| {
            let Some(credit) = c.regen_credit.get_mut(index) else {
                return 0;
            };
            *credit += if index == 0 { hp } else { mp };
            let whole = *credit as u32;
            *credit -= f64::from(whole);
            whole
        });
        let before = npc.vitals.hp_percent();
        npc.vitals.gain(hp, mp);
        let position = npc.position;
        if before != npc.vitals.hp_percent() {
            self.publish_state_at(id, position);
        }
    }

    /// MSG-097: send `CompanionVitals` when a value changed, at most once per 250 ms per companion. A change
    /// inside the window (a strike, a feed, a GM edit) waits; every tick retries, so the latest values are
    /// sent as soon as the window ends.
    pub(super) fn publish_companion_vitals(&mut self, id: EntityId) {
        let Some(update) = self.companion_vitals(id) else {
            return;
        };
        let Some(npc) = self.npcs.entities.get_mut(&id) else {
            return;
        };
        let (Some(owner), Some(c)) = (npc.owner, npc.companion.as_mut()) else {
            return;
        };
        let window = u64::from(self.hz).div_ceil(4);
        if c.vitals_shown.as_ref() == Some(&update)
            || c.vitals_sent
                .is_some_and(|sent| self.tick.saturating_sub(sent) < window)
        {
            return;
        }
        c.vitals_shown = Some(update.clone());
        c.vitals_sent = Some(self.tick);
        self.send_companion(owner, ServerMessage::CompanionVitals(update));
        self.release_held_replies(owner);
    }

    /// A companion's current vitals, as `CompanionVitals` would carry them.
    fn companion_vitals(&self, id: EntityId) -> Option<CompanionVitals> {
        let npc = self.npcs.entities.get(&id)?;
        npc.companion.as_ref()?;
        Some(CompanionVitals {
            id,
            hp: npc.vitals.hp,
            hp_max: npc.vitals.hp_max,
            mp: npc.vitals.mp,
            mp_max: npc.vitals.mp_max,
            satiety: self.live_record(id).map(|r| r.satiety),
        })
    }

    /// True when a living companion's current vitals differ from those its owner was last shown, so a tick will
    /// still send them.
    fn companion_vitals_unsent(&self, id: EntityId) -> bool {
        let Some(update) = self.companion_vitals(id) else {
            return false;
        };
        self.npcs.entities.get(&id).is_some_and(|npc| {
            npc.alive()
                && npc
                    .companion
                    .as_ref()
                    .is_some_and(|c| c.vitals_shown.as_ref() != Some(&update))
        })
    }

    /// MSG-093 sends a request's `CompanionVitals` before its reply. When MSG-097's window holds the vitals
    /// back, the reply waits for them (at most 250 ms); otherwise it is sent now.
    pub(super) fn reply_after_vitals(&mut self, owner: EntityId, reply: ServerMessage) {
        let waiting = self
            .active_familiar(owner)
            .is_some_and(|id| self.companion_vitals_unsent(id));
        let Some(player) = self.residents.get_mut(&owner) else {
            return;
        };
        if waiting || !player.familiar.held_replies.is_empty() {
            player.familiar.held_replies.push(reply);
        } else {
            player.output.send(cs_proto::Role::World, reply);
        }
    }

    /// Send the replies held for an owner, in order.
    pub(in crate::zone) fn release_held_replies(&mut self, owner: EntityId) {
        if let Some(player) = self.residents.get_mut(&owner) {
            for reply in std::mem::take(&mut player.familiar.held_replies) {
                player.output.send(cs_proto::Role::World, reply);
            }
        }
    }

    /// Release held replies whose vitals can no longer be sent (the companion died, left or was dismissed)
    /// or no longer differ.
    pub(super) fn release_stale_held_replies(&mut self) {
        let owners: Vec<_> = self
            .residents
            .iter()
            .filter(|(_, player)| !player.familiar.held_replies.is_empty())
            .map(|(&owner, _)| owner)
            .collect();
        for owner in owners {
            if !self
                .active_familiar(owner)
                .is_some_and(|id| self.companion_vitals_unsent(id))
            {
                self.release_held_replies(owner);
            }
        }
    }
}
