use std::collections::BTreeSet;

use cs_proto::{EntityDespawnReason, EntityId, EntityState, Role, ServerMessage, entity_state_bits::HIDDEN};
use cs_script::Value;
use cs_storage::GmLevel;

use crate::data::skills::StatusState;

use super::{Zone, entity::EntityRef, live::despawn, npc::combat};

impl Zone {
    pub(super) fn detect_range(&self, id: EntityId) -> Option<f64> {
        let (timers, requires_npc_effect) = match self.entity_ref(id)? {
            EntityRef::Player(player) => (&player.skill_timers, false),
            EntityRef::Npc(npc) => (&npc.skill_timers, npc.requires_npc_effect()),
        };
        timers.detection(&self.simulation.data.skills, requires_npc_effect)
    }

    pub(super) fn hidden_from(&self, viewer: EntityId, target: EntityId) -> bool {
        if viewer == target || !self.skill_active(target, StatusState::Stealth) {
            return false;
        }
        let Some(observer) = self.entity_ref(viewer) else {
            return true;
        };
        let gm = match &observer {
            EntityRef::Player(player) => player.gm_level,
            EntityRef::Npc(_) => GmLevel::Player,
        };
        self.stealth_hidden(
            target,
            viewer,
            observer.position(),
            gm,
            self.detect_range(viewer),
            None,
        )
    }

    pub(super) fn stealth_hidden(
        &self,
        target: EntityId,
        viewer: EntityId,
        position: [f32; 3],
        gm: GmLevel,
        detect: Option<f64>,
        entering: Option<&Value>,
    ) -> bool {
        if self
            .npcs
            .entities
            .get(&target)
            .and_then(|npc| npc.companion.as_ref())
            .is_some_and(|c| c.stance == cs_proto::Stance::Hide)
        {
            return self.companion_owner(target) != Some(viewer)
                && gm < GmLevel::GameMaster
                && (self.npcs.entities.contains_key(&viewer)
                    || self.relation_is_enemy(viewer, target, entering));
        }
        viewer != target
            && gm < GmLevel::GameMaster
            && self.skill_active(target, StatusState::Stealth)
            && self.entity_ref(target).is_some_and(|subject| {
                (self.npcs.entities.contains_key(&viewer) || self.relation_is_enemy(viewer, target, entering))
                    && detect.is_none_or(|range| {
                        super::npc::navigation::distance(position, subject.position()) > range
                    })
            })
    }

    /// Rechecks every pair of `entity` and the players or entities around it that a stealth can
    /// hide (WLD-063 stealth interest): `entity` as seen by each player around it, and, for a
    /// player, each entity around it as seen by that player.
    ///
    /// SRV-010A: a pair changes only when its target has the stealth state or the pair is
    /// already hidden ([`Self::refresh_stealth_pair`]), so the others are skipped unchecked: the
    /// pairs rechecked, their order and what they send are those of checking every pair.
    pub(super) fn refresh_stealth_interest(&mut self, entity: EntityId) {
        if self.skill_active(entity, StatusState::Stealth) || self.hides_from_someone(entity) {
            for viewer in self.neighbours(entity) {
                self.refresh_stealth_pair(entity, viewer);
            }
        }
        if let Some(player) = self.residents.get(&entity) {
            let region = self.regions.at(player.spawn.position);
            let targets = match &self.stealthed {
                // While a tick applies its moves, only the entities that may be stealthed and
                // those already hidden from this player, among the ones around it.
                Some(stealthed) => stealthed
                    .iter()
                    .copied()
                    .chain(
                        self.stealth_interest
                            .keys()
                            .filter(|&&(_, viewer)| viewer == entity)
                            .map(|&(target, _)| target),
                    )
                    .filter(|&target| self.regions.near(region, target, entity))
                    .collect(),
                None => self.regions.nearby(region, entity),
            };
            for target in targets {
                self.refresh_stealth_pair(target, entity);
            }
        }
        if self.skill_active(entity, StatusState::Stealth) || self.npcs.entities.contains_key(&entity) {
            self.lose_hidden_npc_targets(entity);
        }
    }

    /// Whether some pair with `entity` as its target is hidden or fading.
    fn hides_from_someone(&self, entity: EntityId) -> bool {
        self.stealth_interest
            .range((entity, EntityId::MIN)..=(entity, EntityId::MAX))
            .next()
            .is_some()
    }

    /// Every entity with the stealth state now.
    pub(super) fn stealthed_now(&self) -> BTreeSet<EntityId> {
        self.residents
            .keys()
            .chain(self.npcs.entities.keys())
            .copied()
            .filter(|&id| self.skill_active(id, StatusState::Stealth))
            .collect()
    }

    /// `entity`'s statuses changed: keeps the move-time stealth set ([`Zone::stealthed`]) exact.
    pub(super) fn note_stealth(&mut self, entity: EntityId) {
        if self.stealthed.is_some() {
            let stealthed = self.skill_active(entity, StatusState::Stealth);
            if let Some(set) = &mut self.stealthed {
                if stealthed {
                    set.insert(entity);
                } else {
                    set.remove(&entity);
                }
            }
        }
    }

    /// `entity` came with statuses of its own (it entered, or its timers were restored): it may be
    /// stealthed from now on.
    pub(super) fn may_be_stealthed(&mut self, entity: EntityId) {
        if let Some(set) = &mut self.stealthed {
            set.insert(entity);
        }
    }

    fn refresh_stealth_pair(&mut self, target: EntityId, viewer: EntityId) {
        let Some(subject) = self.entity_ref(target) else {
            return;
        };
        let Some(player) = self.visible_recipient(viewer, subject.invisible()) else {
            return;
        };
        let key = (target, viewer);
        let hidden = self.hidden_from(viewer, target);
        let previous = self.stealth_interest.get(&key).copied();
        if hidden && previous.is_none() {
            let spawn = subject.spawn();
            player.output.send(
                Role::World,
                ServerMessage::EntityState(EntityState {
                    id: target,
                    hp_pct: spawn.hp_pct,
                    state: spawn.state | HIDDEN,
                }),
            );
            let delay = crate::zone::skills::ticks(self.simulation.skills.stealth_despawn_delay, self.hz);
            let deadline = if delay == 0 {
                player
                    .output
                    .send(Role::World, despawn(target, EntityDespawnReason::OutOfRange));
                None
            } else {
                Some(self.tick.saturating_add(delay))
            };
            self.stealth_interest.insert(key, deadline);
            combat::interest_lost(viewer, target, self);
        } else if !hidden && let Some(fading) = previous {
            let spawn = subject.spawn();
            self.stealth_interest.remove(&key);
            let Some(player) = self.visible_recipient(viewer, false) else {
                return;
            };
            if fading.is_some() {
                player.output.send(
                    Role::World,
                    ServerMessage::EntityState(EntityState {
                        id: target,
                        hp_pct: spawn.hp_pct,
                        state: spawn.state,
                    }),
                );
            } else {
                player.output.send(Role::World, ServerMessage::EntitySpawn(spawn));
                if let Some(message) = self.siege_standing_on_spawn(target, &player.character) {
                    player.output.send(Role::World, message);
                }
                if let Some(sign) = self.stall_sign(target) {
                    player.output.send(Role::World, sign);
                }
                self.spawn_statuses(target, |message| player.output.send(Role::World, message));
            }
        }
    }

    pub(super) fn tick_stealth_interest(&mut self) {
        for (&(target, viewer), deadline) in &mut self.stealth_interest {
            if deadline.is_some_and(|deadline| self.tick >= deadline) {
                *deadline = None;
                if let Some(player) = self.residents.get(&viewer).filter(|player| !player.frozen) {
                    player
                        .output
                        .send(Role::World, despawn(target, EntityDespawnReason::OutOfRange));
                }
            }
        }
    }
}
