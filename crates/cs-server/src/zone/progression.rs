use cs_proto::{
    EntityId, ExperienceBonus, LevelChange, LevelExperience, Role, ServerMessage, SkillPointsReason,
};
use tracing::warn;

use cs_script::Rng;

use super::{
    Resident, Rules, Zone,
    party_award::LevelGain,
    rules::{CharacterRuleInput, M6Call},
};

pub(super) struct ExperienceAward {
    amount: u64,
    bonus: u16,
    skip_rewards: bool,
    royal_bonus: bool,
}

impl Zone {
    pub(super) fn gain_experience(&mut self, id: EntityId, amount: u64, bonus: u16) {
        self.grant_experience(id, amount, bonus, true);
    }

    pub(super) fn restore_experience(&mut self, id: EntityId, amount: u64) {
        self.grant_experience(id, amount, 0, false);
    }

    fn grant_experience(&mut self, id: EntityId, amount: u64, bonus: u16, royal_bonus: bool) {
        self.apply_experience(
            id,
            ExperienceAward {
                amount,
                bonus,
                skip_rewards: false,
                royal_bonus,
            },
        );
    }

    pub(super) fn apply_experience(&mut self, id: EntityId, mut award: ExperienceAward) {
        let Some(player) = self.residents.get_mut(&id) else {
            return;
        };
        let stats = &self.simulation.stats;
        // A resurrection can clear the death record while an event write delays its award.
        award.skip_rewards |= !stats.grants_level_rewards(&player.character.state);
        if let Some(pending) = self.pending_events.get_mut(&id) {
            pending.experience.push(award);
            return;
        }
        let ExperienceAward {
            amount,
            bonus,
            skip_rewards,
            royal_bonus,
        } = award;
        let previous_level = player.character.state.level;
        let previous_experience = player.character.state.experience;
        let previous_skill_points = stats.free_skill_points(&player.character.state);
        let previous_hp_pct = player.spawn.hp_pct;
        let amount = self.rules.experience_gain(amount, || {
            CharacterRuleInput::live(
                &player.character,
                &player.rule_stats.base,
                player.spawn.form,
                player.spawn.state,
                player.rule_stats.equipment.clone(),
                player.rule_stats.inventory_profile.as_deref(),
            )
            .for_player_rule(&player.rule_stats)
        });
        let amount = if royal_bonus {
            self.simulation
                .wars
                .ruler_gain(self.world, player.character.nation, true, amount)
        } else {
            amount
        };
        let state = &mut player.character.state;
        state.experience = state.experience.saturating_add(amount);
        let mut gains = Vec::new();
        for _ in stats.level_steps(previous_level) {
            if !stats.advance_level(&mut player.character.state) {
                break;
            }
            player.rederive(stats, &self.rules);
            let level = player.character.state.level;
            if skip_rewards {
                gains.push(LevelGain {
                    level,
                    stat_points: false,
                });
                continue;
            }
            player.refill_after_level_change(stats);
            let stat_points = player.award_level_rewards(stats, &self.rules, &self.npcs.rng);
            gains.push(LevelGain { level, stat_points });
        }
        stats.cap_experience(&mut player.character.state, previous_level);
        player.publish_snapshot();

        let level_changed = player.character.state.level != previous_level;
        let hp_pct_changed = player.spawn.hp_pct != previous_hp_pct;
        let skill_points_changed = stats.free_skill_points(&player.character.state) != previous_skill_points;
        if (2..=10_000).contains(&bonus) {
            let message = ServerMessage::ExperienceBonus(ExperienceBonus { id, times: bonus });
            player.output.send(Role::World, message.clone());
            self.send_entity_update(id, &self.neighbours(id), &message);
        }
        if level_changed {
            self.publish_level(id);
            self.refresh_inventory_capacity(id);
        }
        if let Some(player) = self.residents.get(&id) {
            if skill_points_changed {
                player.send_skill_points(
                    &self.simulation.stats,
                    &self.simulation.data.skills,
                    SkillPointsReason::Level,
                );
            }
            player.send_vitals(None);
            if hp_pct_changed {
                self.publish_state_at(id, player.spawn.position);
            }
        }
        if let Some(player) = self.residents.get(&id) {
            let level = player.character.state.level;
            let experience = player.character.state.experience;
            self.party_level_awards(id, gains);
            self.event_levels(id, previous_level, level);
            if self.simulation.data.quests.config.offer_on_experience
                && (level > previous_level || experience > previous_experience)
            {
                self.automatic_quest(id);
            }
        }
    }

    pub(super) fn publish_level(&self, id: EntityId) {
        let Some(player) = self.residents.get(&id) else {
            return;
        };
        let state = &player.character.state;
        let level = state.level;
        player.output.send(
            Role::World,
            ServerMessage::LevelChange(LevelChange {
                id,
                level,
                own: Some(LevelExperience {
                    experience: state.experience,
                    experience_next: self.simulation.stats.experience_next(level),
                }),
            }),
        );
        self.send_entity_update(
            id,
            &self.neighbours(id),
            &ServerMessage::LevelChange(LevelChange { id, level, own: None }),
        );
    }
}

impl Resident {
    /// WLD-094: the rule `level_rewards` for the level the character has just reached, its view
    /// taken after that level's derivation; the points go to the free pools. Real levelling and
    /// GM `level` (GM-002, Q-1578) both award each level through this. True when the rule gave
    /// stat points (NQS-071's `awards_stat_points`).
    pub(super) fn award_level_rewards(
        &mut self,
        stats: &crate::world::Stats,
        rules: &Rules,
        rng: &Rng,
    ) -> bool {
        let character = CharacterRuleInput::live(
            &self.character,
            &self.rule_stats.base,
            self.spawn.form,
            self.spawn.state,
            self.rule_stats.equipment.clone(),
            self.rule_stats.inventory_profile.as_deref(),
        )
        .for_player_rule(&self.rule_stats);
        let call = M6Call::LevelRewards {
            character: &character,
            new_level: self.character.state.level,
        };
        match rules.call(call, rng) {
            Ok(Some(rewards)) => {
                stats.add_level_rewards(
                    &mut self.character,
                    &mut self.rule_stats,
                    &mut self.stats,
                    &rewards,
                );
                awards_stat_points(&rewards)
            }
            Ok(None) => false,
            Err(error) => {
                warn!(%error, "level_rewards failed");
                false
            }
        }
    }

    pub(super) fn refill_after_level_change(&mut self, stats: &crate::world::Stats) {
        // Death remains in force until RespawnRequest.
        if stats.refill_on_level && self.alive() {
            self.refill_vitals();
        }
    }

    pub(super) fn refill_vitals(&mut self) {
        self.character.state.hp = self.rule_stats.hp_max;
        self.character.state.mp = self.rule_stats.mp_max;
        self.spawn.hp_pct = 100;
    }
}

/// NQS-071: whether a `level_rewards` result gives stat points for its level.
pub(super) fn awards_stat_points(rewards: &cs_script::Value) -> bool {
    rewards
        .field("stat_points")
        .and_then(|points| points.as_int())
        .is_some_and(|points| points > 0)
}
