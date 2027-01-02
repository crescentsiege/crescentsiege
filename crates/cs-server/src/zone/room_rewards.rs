//! ROM-031, ROM-032: an event room's zone pays a player's reward at the result and revives its dead before the move
//! out. The reward (the rule's points, money and items, the experience, and `cost_percent`) is one storage
//! transaction with the run's guard row, queued: no zone waits for it (Q-2693); the character in memory changes only
//! once it is acknowledged.

use cs_proto::InventoryReason;
use cs_script::Value;
use cs_storage::{CharId, Character, WarPayout};

use super::Zone;
use super::party_award::LevelGain;
use super::progression::{Before, Derivation, experience_gain, plan_levels};
use crate::war::Error;
use crate::war::room_rewards::RoomReward;

/// One player's reward at a room's result (ROM-031).
#[derive(Debug, Clone)]
pub(crate) struct RoomGrant {
    pub(crate) run: u64,
    pub(crate) event: u16,
    pub(crate) character: CharId,
    /// The player's team (its nation; 0 in a squad).
    pub(crate) nation: u8,
    pub(crate) reward: RoomReward,
    /// `cost_percent` of its outcome, taken first.
    pub(crate) cost_percent: u8,
}

impl RoomGrant {
    pub(crate) fn is_empty(&self) -> bool {
        self.reward.is_empty() && self.cost_percent == 0
    }
}

/// ROM-031: the experience after `cost_percent` of the level's requirement is taken (never below the level's start:
/// no level is lost), and the gain before `experience_gain`: `experience` plus `experience_percent` of the requirement.
fn experience_change(stats: &crate::world::Stats, character: &Character, grant: &RoomGrant) -> (u64, u64) {
    let state = &character.state;
    let (start, requirement) = stats.level_requirement(state.level);
    let share =
        |percent: u8| u64::try_from(u128::from(requirement) * u128::from(percent) / 100).unwrap_or(u64::MAX);
    let after_cost = state
        .experience
        .saturating_sub(share(grant.cost_percent))
        .max(start)
        .min(state.experience);
    let gain = grant
        .reward
        .experience
        .saturating_add(share(grant.reward.experience_percent));
    (after_cost, gain)
}

/// ROM-031 (Q-2693): the one storage step of a room reward: the planned payout with its run's guard row, in one
/// transaction (`cs_storage::RoomRewardCommit`), after the items' places are planned. Run on a task of its own, never
/// in a zone's loop. The payout as planned, and true when written now, false when the run had paid the character.
async fn commit_room_grant(
    simulation: std::sync::Arc<super::Simulation>,
    world: cs_storage::WorldId,
    grant: RoomGrant,
    planned: Character,
    view: Value,
    capacity: u32,
) -> Result<(WarPayout, bool), Error> {
    let reward = grant.reward.war_reward(grant.character, grant.nation);
    let payout = simulation
        .wars
        .plan_payout(
            &simulation.storage,
            &simulation.inventory,
            &reward,
            crate::inventory::ItemPlayer {
                character: &planned,
                rule_view: view.clone(),
                rules: None,
                familiar: None,
            },
            capacity,
        )
        .await?;
    let commit = cs_storage::RoomRewardCommit {
        world,
        run: grant.run,
        event: grant.event,
        payout,
    };
    simulation
        .wars
        .commit_room_payout(&simulation, commit, &reward, &view)
        .await
}

/// ROM-031 (Q-2693): a resident's room reward whose commit is on its way: its character is held (`transfer_pending`)
/// until the commit is back, then becomes what was stored.
pub(super) struct PendingRoomReward {
    entity: cs_proto::EntityId,
    before: Before,
    gains: Vec<LevelGain>,
    planned: Character,
    write: tokio::sync::oneshot::Receiver<Result<(WarPayout, bool), Error>>,
}

/// ROM-031: a disconnected player's reward, paid from storage outside any zone's loop: loaded under the character's
/// entry lock, planned by a zone of the world (its rules give the gain and the level rewards), committed here.
pub(crate) async fn stored_room_reward(
    simulation: std::sync::Arc<super::Simulation>,
    world: cs_storage::WorldId,
    planner: super::ZoneHandle,
    grant: RoomGrant,
) -> Result<bool, Error> {
    let entry = simulation.wars.character_entry(grant.character);
    let _offline_payout = entry.lock().await;
    if simulation.selecting_or_present(world, grant.character) {
        return Err(Error::RewardBusy);
    }
    let Some(character) = simulation
        .storage
        .load_character(grant.character)?
        .await?
        .filter(|character| character.world == world && character.deleted_at.is_none())
    else {
        return Ok(false);
    };
    let view = simulation
        .wars
        .character_view(&simulation, &character, false)
        .await?;
    let planned = planner.plan_stored_room_reward(grant.clone(), character).await?;
    let capacity = simulation.inventory.default_capacity;
    commit_room_grant(simulation, world, grant, planned, view, capacity)
        .await
        .map(|(_, paid)| paid)
}

impl Zone {
    /// ROM-031 (Q-2693): queues a resident's reward: planned here from memory (the cost, the gain, its levels with their
    /// rewards), committed on a task of its own; `reply` has the commit's answer (true: paid now, false: paid before).
    /// The zone never waits for it; the character is held until the commit is back ([`Self::complete_room_rewards`]).
    /// Busy when the character is not resident here or is held by another write.
    pub(super) async fn queue_room_reward(
        &mut self,
        grant: RoomGrant,
        reply: tokio::sync::oneshot::Sender<Result<bool, Error>>,
    ) {
        let Some(entity) = self.entity(grant.character).ok().filter(|entity| {
            !self.pending_events.contains_key(entity)
                && self
                    .residents
                    .get(entity)
                    .is_some_and(|player| !player.inventory.transfer_pending && !player.frozen)
        }) else {
            let _ = reply.send(Err(Error::RewardBusy));
            return;
        };
        let simulation = self.simulation.clone();
        let Some(player) = self.residents.get(&entity) else {
            let _ = reply.send(Err(Error::RewardBusy));
            return;
        };
        let stats = &simulation.stats;
        let before = Before::of(stats, player);
        let (after_cost, raw) = experience_change(stats, &player.character, &grant);
        let gain = if grant.reward.plain {
            raw
        } else {
            experience_gain(&self.rules, player, raw)
        };
        let mut planned = player.character.clone();
        planned.state.experience = after_cost.saturating_add(gain);
        let derivation = Derivation::Live {
            id: entity,
            form: player.spawn.form,
            bits: player.spawn.state,
            effects: &player.status_effects,
            alive: player.alive(),
        };
        // A live derivation reads memory only: nothing here waits for storage.
        let gains = plan_levels(stats, &self.rules, &self.npcs.rng, derivation, &mut planned).await;
        let profile = &simulation.inventory;
        let view = player.inventory_rule_view();
        let capacity =
            super::inventory::capacity(profile, &self.rules, profile.custom_capacity.then_some(&view));
        let (sender, write) = tokio::sync::oneshot::channel();
        let world = self.world;
        let commit = planned.clone();
        tokio::spawn(async move {
            let result = commit_room_grant(simulation, world, grant, commit, view, capacity).await;
            let _ = reply.send(
                result
                    .as_ref()
                    .map(|(_, paid)| *paid)
                    .map_err(|_| Error::RewardBusy),
            );
            let _ = sender.send(result);
        });
        if let Some(player) = self.residents.get_mut(&entity) {
            player.inventory.transfer_pending = true;
        }
        self.room_reward_writes.push(PendingRoomReward {
            entity,
            before,
            gains,
            planned,
            write,
        });
    }

    /// ROM-031: plans a stored character's reward (the cost, the gain through this zone's rules, its levels with their
    /// rewards) for [`stored_room_reward`]; nothing here waits for storage.
    pub(super) async fn plan_stored_room_reward(
        &mut self,
        grant: &RoomGrant,
        character: Character,
    ) -> Character {
        let stats = &self.simulation.stats;
        let (after_cost, raw) = experience_change(stats, &character, grant);
        let gain = if grant.reward.plain {
            raw
        } else {
            self.rules
                .experience_gain(raw, || stats.stored_rule_view(&character))
        };
        let mut planned = character;
        planned.state.experience = after_cost.saturating_add(gain);
        plan_levels(
            stats,
            &self.rules,
            &self.npcs.rng,
            Derivation::Stored,
            &mut planned,
        )
        .await;
        planned
    }

    /// ROM-031 (Q-2693): installs each queued reward whose commit is back: what was stored becomes the character in
    /// memory and its messages go out (nothing is rolled again); a reward paid before, or refused, only releases it.
    pub(super) fn complete_room_rewards(&mut self) {
        for pending in std::mem::take(&mut self.room_reward_writes) {
            let PendingRoomReward {
                entity,
                before,
                gains,
                planned,
                mut write,
            } = pending;
            let result = match write.try_recv() {
                Ok(result) => result,
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                    self.room_reward_writes.push(PendingRoomReward {
                        entity,
                        before,
                        gains,
                        planned,
                        write,
                    });
                    continue;
                }
                Err(tokio::sync::oneshot::error::TryRecvError::Closed) => Err(Error::RewardBusy),
            };
            self.release_room_reward(entity);
            match result {
                Ok((payout, true)) => {
                    #[cfg(feature = "test-hooks")]
                    if self.drop_room_reward_replies {
                        // T-ROM-05: as if the server stopped between the commit and the messages.
                        continue;
                    }
                    self.install_room_reward(entity, before, gains, planned, payout);
                }
                Ok((_, false)) => {}
                Err(error) => tracing::warn!(%entity, %error, "a room reward was not paid"),
            }
        }
    }

    fn release_room_reward(&mut self, entity: cs_proto::EntityId) {
        if let Some(player) = self.residents.get_mut(&entity) {
            player.inventory.transfer_pending = false;
            for freeze in player.inventory.after_transfer_freeze.drain(..) {
                let _ = freeze.send(());
            }
        }
    }

    fn install_room_reward(
        &mut self,
        entity: cs_proto::EntityId,
        before: Before,
        gains: Vec<LevelGain>,
        planned: Character,
        payout: WarPayout,
    ) {
        let simulation = self.simulation.clone();
        let Some(player) = self.residents.get_mut(&entity) else {
            return;
        };
        let stats = &simulation.stats;
        let profile = &simulation.inventory;
        let previous = player.character.state.inventory.clone();
        let old = player.character.state.standing;
        let mut state = planned.state;
        state.item_revision = payout.previous_revision.saturating_add(1);
        state.money = payout.money;
        state.standing = payout.standing;
        if let Some(inventory) = payout.inventory {
            state.inventory = inventory.into();
        }
        player.character.state = state;
        player.rederive(stats, &self.rules);
        if old != player.character.state.standing {
            stats.refresh_point_stats(&player.character, &mut player.rule_stats, &mut player.stats);
        }
        player.publish_inventory(profile, &self.rules, &previous, InventoryReason::War, None);
        player.send_stats();
        self.after_experience(entity, before, 0, gains);
    }

    /// ROM-032: before the move out, the room's dead come alive with full hp (and mp) where they lie.
    pub(super) fn revive_room_dead(&mut self) {
        let dead: Vec<_> = self
            .residents
            .iter()
            .filter(|(_, player)| !player.alive())
            .map(|(&entity, _)| entity)
            .collect();
        for entity in dead {
            self.refill_returning_duelist(entity);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ROM-031: the cost is a percent of the level's requirement, never taking the experience below the level's start;
    /// the gain adds a percent of the requirement to the rule's experience.
    #[test]
    fn rom_031_the_cost_keeps_the_level_and_the_gain_adds_a_share_of_the_requirement() {
        let stats = crate::world::Stats::for_levels_test(&[(1, 1_000), (2, 3_000)], false);
        let character = Character {
            id: CharId(5),
            account_id: None,
            world: 1,
            slot: None,
            name: "Roomer".into(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: Vec::new(),
            state: cs_storage::CharacterState {
                level: 2,
                experience: 1_500,
                ..Default::default()
            },
            deleted_at: None,
            created_at: 0,
            last_saved_at: 0,
            storage_serial_conflicts: Vec::new(),
            blocked_characters: Vec::new(),
        };
        let grant = |cost_percent, experience, experience_percent| RoomGrant {
            run: 1,
            event: 1,
            character: character.id,
            nation: 1,
            reward: RoomReward {
                experience,
                experience_percent,
                ..RoomReward::default()
            },
            cost_percent,
        };
        // Level 2 starts at 1,000 and needs 2,000 more: 10 % is 200.
        assert_eq!(
            experience_change(&stats, &character, &grant(10, 50, 5)),
            (1_300, 150)
        );
        // 50 % would fall below the level's start.
        assert_eq!(experience_change(&stats, &character, &grant(50, 0, 0)).0, 1_000);
    }
}
