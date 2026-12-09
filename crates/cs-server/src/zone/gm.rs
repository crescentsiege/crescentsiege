//! GM effects serialized with combat, movement and zone residency.

use super::inventory::{ConsumeSource, Edit};
use crate::gm::Money;
use crate::inventory::{ItemError, column};
use cs_proto::SkillPointsReason;
use cs_storage::{CharId, GmLevel, ItemPlace};

use super::{Zone, ZoneError, kills::KillCause, npc::death, party_award::LevelGain};

#[derive(Clone, Copy)]
pub(crate) enum GmVitals {
    Heal,
    Level(u16),
    /// GM-002 `statpoints` (Q-1578): the free stat-point pool (`free_stat_points`, WLD-094).
    StatPoints(u16),
    /// GM-002 `exp <n>` (Q-1603): a positive experience change of WLD-094 not from a kill.
    GainExperience(u32),
    /// GM-002 `exp -<n>` (Q-1603): a loss by WLD-095 without a death.
    LoseExperience(u32),
}

#[derive(Clone, Copy)]
pub(crate) enum GmSkills {
    Points(u16),
    Reset,
    Class(u16),
    Status(u16, f64, CharId),
    Unstatus(Option<u16>),
    Cooldowns,
    Cast(u32, Option<CharId>),
}

#[derive(Clone)]
pub(crate) enum GmItems {
    Equip(String, u32),
    Give(u32, u32),
    Take(u32, u32),
    Money(Money),
    Inventory,
    Showcase(u32),
    Durability(String, u32),
    State(ItemPlace, String),
    Drop(u32, Option<u32>),
}

#[derive(Clone, Copy)]
pub(crate) enum GmQuests {
    List,
    Set(u32, Option<cs_storage::QuestStatus>, Option<u8>),
    Counter(u32, u8, u32),
}

impl Zone {
    pub(super) fn gm_quests(
        &mut self,
        target: CharId,
        caller_level: GmLevel,
        action: GmQuests,
        reply: tokio::sync::oneshot::Sender<Result<Vec<String>, ZoneError>>,
    ) {
        use super::events::quests::Work;
        let Some(player) = self.resident_in_zone(target).filter(|player| !player.frozen) else {
            let _ = reply.send(Err(ZoneError::GmPlayer));
            return;
        };
        if let Err(error) = check_target(caller_level, player.session.gm_level()) {
            let _ = reply.send(Err(error));
            return;
        }
        let work = match action {
            GmQuests::List => {
                let rows = std::iter::once(format!("{}'s quests", player.character.name))
                    .chain(player.character.state.events.quests.iter().map(|(id, record)| {
                        format!(
                            "{id} {} step {} variant {} counters {:?} completions {}",
                            record.status.name(),
                            record.step,
                            record.variant,
                            record.counters,
                            record.completions
                        )
                    }))
                    .collect();
                let _ = reply.send(Ok(rows));
                return;
            }
            GmQuests::Set(quest, status, step) => Work::Set { quest, status, step },
            GmQuests::Counter(quest, index, value) => Work::Counter { quest, index, value },
        };
        self.queue_quest_with_reply(player.spawn.id, None, work, Some(reply));
    }

    pub(super) async fn gm_skills(
        &mut self,
        target: CharId,
        caller_level: GmLevel,
        action: GmSkills,
    ) -> Result<(), ZoneError> {
        let player = self.resident_in_zone(target).ok_or(ZoneError::GmPlayer)?;
        check_target(caller_level, player.session.gm_level())?;
        let entity = player.spawn.id;
        match action {
            GmSkills::Status(status, seconds, source) => {
                self.gm_apply_status(entity, status, seconds, source)
            }
            GmSkills::Unstatus(status) => {
                self.gm_end_statuses(entity, status);
                Ok(())
            }
            GmSkills::Cooldowns => {
                self.gm_clear_cooldowns(entity);
                Ok(())
            }
            GmSkills::Cast(skill, target) => {
                let target = match target {
                    Some(target) => {
                        let player = self.resident_in_zone(target).ok_or(ZoneError::GmPlayer)?;
                        check_target(caller_level, player.session.gm_level())?;
                        Some(player.spawn.id)
                    }
                    None => None,
                };
                self.gm_cast(entity, skill, target).await
            }
            _ => self.gm_change_skill_points(target, action),
        }
    }

    fn gm_change_skill_points(&mut self, target: CharId, action: GmSkills) -> Result<(), ZoneError> {
        let player = self.resident_in_zone(target).ok_or(ZoneError::GmPlayer)?;
        if player.inventory.transfer_pending {
            return Err(ZoneError::InventoryBusy);
        }
        let entity = player.spawn.id;
        let stats = &self.simulation.stats;
        let mut next = player.character.clone();
        let free = match action {
            GmSkills::Points(free) => free,
            GmSkills::Reset => {
                next.state.skill_points.clear();
                self.reset_skill_total(player)
            }
            GmSkills::Class(class) => {
                next.class = class;
                self.install_class(entity, next, None, SkillPointsReason::Gm)?;
                self.publish_class(entity);
                return Ok(());
            }
            _ => return Err(ZoneError::GmArgument("invalid skill point command")),
        };
        if !stats.set_free_skill_points(&mut next.state, free) {
            return Err(ZoneError::GmArgument(
                "profile is missing the free_skill_points stat",
            ));
        }
        if matches!(action, GmSkills::Reset) && !self.log_skill_payment(&player.character, None, 0) {
            return Err(ZoneError::GmArgument("could not log the skill reset"));
        }
        let player = self.residents.get_mut(&entity).ok_or(ZoneError::GmPlayer)?;
        player.character = next;
        player.publish_skill_points(stats);
        player.send_skill_points(stats, &self.simulation.data.skills, SkillPointsReason::Gm);
        Ok(())
    }

    pub(super) fn gm_items(
        &mut self,
        target: CharId,
        caller_level: GmLevel,
        action: GmItems,
    ) -> Result<Vec<String>, ZoneError> {
        let player = self.resident_in_zone(target).ok_or(ZoneError::GmPlayer)?;
        check_target(caller_level, player.session.gm_level())?;
        let profile = &self.simulation.inventory;
        let worn_place = |slot: &str| {
            let slots = profile.catalog.slots();
            let slot = slot
                .parse::<u8>()
                .ok()
                .and_then(|id| slots.get(id))
                .or_else(|| slots.by_key(slot));
            slot.map(|slot| ItemPlace {
                area: profile.worn(),
                index: slot.id.into(),
            })
            .ok_or(ZoneError::GmArgument("unknown equipment slot"))
        };
        let (edit, report) = match action {
            GmItems::Showcase(item) => {
                profile
                    .catalog
                    .resolve(item)
                    .ok_or(ZoneError::GmArgument("unknown item number"))?;
                let entity = player.spawn.id;
                let effects = self.showcase_effects(entity, item, None, None, None, true, None);
                self.publish_event_effects(entity, effects);
                return Ok(vec![format!("showed item {item}")]);
            }
            GmItems::Equip(slot, item) => (
                Edit::Equip {
                    to: worn_place(&slot)?,
                    item,
                    skip_equip_rule: caller_level == GmLevel::Administrator,
                },
                format!("equipment slot {slot} set to {item}"),
            ),
            GmItems::Give(item, count) => (
                Edit::Put {
                    item,
                    count,
                    check_capacity: caller_level != GmLevel::Administrator,
                    state: 0,
                },
                format!("gave item {item} x{count}"),
            ),
            GmItems::Take(item, count) => (
                Edit::TakeNumber {
                    item,
                    count,
                    source: ConsumeSource::Script,
                },
                format!("took item {item} x{count}"),
            ),
            GmItems::Money(change) => {
                let current = player.character.state.money;
                let delta = match change {
                    Money::Set(amount) => i128::from(amount) - i128::from(current),
                    Money::Add(amount) => i128::from(amount),
                    Money::Subtract(amount) => -i128::from(amount),
                };
                let next = crate::inventory::balance(current, delta, profile.money_max)?;
                (Edit::Money(delta), format!("money set to {next}"))
            }
            GmItems::Inventory => {
                let mut report = vec![format!(
                    "{} inventory (money {})",
                    player.character.name, player.character.state.money
                )];
                report.extend(player.character.state.inventory.iter().map(|slot| {
                    let item = &slot.item;
                    format!(
                        "{}:{} item {} x{} serial {} durability {} state {}",
                        slot.place.area,
                        slot.place.index,
                        item.item,
                        item.count,
                        item.serial,
                        item.durability,
                        item.state,
                    )
                }));
                return Ok(report);
            }
            GmItems::Durability(slot, value) => {
                let place = worn_place(&slot)?;
                let item = player
                    .character
                    .state
                    .inventory
                    .iter()
                    .find(|item| item.place == place)
                    .cloned()
                    .ok_or(ItemError::Stale)?;
                let max = column(
                    profile
                        .catalog
                        .resolve(item.item.item)
                        .ok_or(ItemError::NotAllowed)?,
                    "durability_max",
                );
                let entity = player.spawn.id;
                let player = self.residents.get_mut(&entity).ok_or(ZoneError::GmPlayer)?;
                player.apply_durability(&item, value, max, &self.simulation, &self.rules)?;
                self.publish_inventory_looks(entity);
                return Ok(vec![format!("durability in slot {slot} set to {value}")]);
            }
            GmItems::State(place, state) => {
                let value = profile
                    .state_id(&state)
                    .ok_or(ZoneError::GmArgument("unknown item state"))?;
                (
                    Edit::State(place, value),
                    format!("state in {}:{} set to {state}", place.area, place.index),
                )
            }
            GmItems::Drop(table, rolls) => return self.gm_drop(target, table, rolls),
        };
        let name = player.character.name.clone();
        self.edit_inventory_as(target, edit, true)?;
        Ok(vec![format!("{name}: {report}")])
    }

    pub(super) async fn gm_kill(&mut self, caller: CharId, target: Option<CharId>) -> Result<(), ZoneError> {
        let caller = self.resident_in_zone(caller).ok_or(ZoneError::Missing)?;
        let killer = caller.spawn.id;
        let victim = match target {
            Some(target) => self.resident_in_zone(target).ok_or(ZoneError::GmPlayer)?.spawn.id,
            None => caller.targeting.selected().ok_or(ZoneError::GmSelection)?,
        };
        match self.entity_ref(victim) {
            Some(super::entity::EntityRef::Player(player)) if !player.frozen => {
                check_target(caller.session.gm_level(), player.session.gm_level())?;
            }
            Some(super::entity::EntityRef::Npc(_)) => {}
            _ => return Err(ZoneError::GmPlayer),
        }
        death::kill(victim, Some(killer), KillCause::Gm, self).await;
        Ok(())
    }

    pub(super) fn gm_vitals(
        &mut self,
        target: CharId,
        caller_level: GmLevel,
        action: GmVitals,
    ) -> Result<(), ZoneError> {
        let player = self.resident_in_zone(target).ok_or(ZoneError::GmPlayer)?;
        check_target(caller_level, player.session.gm_level())?;
        let id = player.spawn.id;
        if let GmVitals::GainExperience(amount) = action {
            // `experience_gain`, thresholds, `level.single_step`, refill, `level_rewards`,
            // `LevelChange` and `SelfStats` exactly as for a kill's share (WLD-093), with no
            // bonus multiplier; a pending event write applies it after its own.
            self.gain_experience(id, amount.into(), 0);
            return Ok(());
        }
        let previous_level = player.character.state.level;
        let previous_hp_pct = player.spawn.hp_pct;
        let previous_skill_points = self.simulation.stats.free_skill_points(&player.character.state);
        let player = self.residents.get_mut(&id).ok_or(ZoneError::GmPlayer)?;
        // NQS-071: the levels a raise passed, each with whether its award added stat points.
        let mut gains = Vec::new();
        match action {
            GmVitals::Heal => {
                if !player.alive() {
                    return Err(ZoneError::GmDead);
                }
                player.refill_vitals();
            }
            GmVitals::Level(level) => {
                let stats = &self.simulation.stats;
                if !(1..=stats.max_level()).contains(&level) {
                    return Err(ZoneError::GmLevelRange(stats.max_level()));
                }
                // The pending event will install its snapshot's level and experience.
                if self.pending_events.contains_key(&id) {
                    return Err(ZoneError::InventoryBusy);
                }
                // Each level passed is derived and rewarded in turn, as WLD-094 levels; a failed
                // derivation at any of them leaves the character as it was.
                let before = (
                    player.character.clone(),
                    player.stats.clone(),
                    player.rule_stats.clone(),
                    player.spawn.hp_pct,
                    player.spawn.level,
                );
                // GM-002 (Q-1578): raising applies `level_rewards` once for each level passed,
                // with WLD-094's refill before each award; lowering grants nothing.
                let rewarded = level > previous_level && stats.grants_level_rewards(&player.character.state);
                let first = if rewarded { previous_level + 1 } else { level };
                player.character.state.experience = 0;
                for step in first..=level {
                    player.character.state.level = step;
                    if !player.rederive(stats, &self.rules) {
                        let (character, wire, rule_stats, hp_pct, spawn_level) = before;
                        player.character = character;
                        player.stats = wire;
                        player.rule_stats = rule_stats;
                        player.spawn.hp_pct = hp_pct;
                        player.spawn.level = spawn_level;
                        return Err(ZoneError::GmLevelStats);
                    }
                    if rewarded {
                        player.refill_after_level_change(stats);
                        let stat_points = player.award_level_rewards(stats, &self.rules, &self.npcs.rng);
                        gains.push(LevelGain {
                            level: step,
                            stat_points,
                        });
                    }
                }
                if !rewarded {
                    gains.extend((previous_level + 1..=level).map(|level| LevelGain {
                        level,
                        stat_points: false,
                    }));
                }
                player.refill_after_level_change(stats);
            }
            GmVitals::StatPoints(points) => {
                let stats = &self.simulation.stats;
                if player.inventory.transfer_pending {
                    return Err(ZoneError::InventoryBusy);
                }
                if !stats.set_free_stat_points(&mut player.character.state, points) {
                    return Err(ZoneError::GmArgument(
                        "profile is missing the free_stat_points stat",
                    ));
                }
                stats.refresh_point_stats(&player.character, &mut player.rule_stats, &mut player.stats);
            }
            // Applied through `gain_experience` above.
            GmVitals::GainExperience(_) => return Ok(()),
            GmVitals::LoseExperience(amount) => {
                // The pending event will install its snapshot's level and experience.
                if self.pending_events.contains_key(&id) {
                    return Err(ZoneError::InventoryBusy);
                }
                // WLD-095 as at a death, but no death: no pending loss or `last_death` record.
                let stats = &self.simulation.stats;
                stats.lose_experience(&mut player.character.state, amount.into());
                if player.character.state.level != previous_level {
                    player.rederive(stats, &self.rules);
                }
            }
        }
        player.publish_snapshot();
        let new_level = player.character.state.level;
        let level_changed = new_level != previous_level;
        let hp_pct_changed = player.spawn.hp_pct != previous_hp_pct;
        let position = player.spawn.position;
        if level_changed {
            self.publish_level(id);
        }
        self.refresh_inventory_capacity(id);
        if let Some(player) = self.residents.get(&id) {
            // As WLD-094's level-up: the skill pool the awards changed, then the stats.
            if self.simulation.stats.free_skill_points(&player.character.state) != previous_skill_points {
                player.send_skill_points(
                    &self.simulation.stats,
                    &self.simulation.data.skills,
                    SkillPointsReason::Level,
                );
            }
            player.send_vitals(None);
        }
        if hp_pct_changed {
            self.publish_state_at(id, position);
        }
        self.party_level_awards(id, gains);
        self.event_levels(id, previous_level, new_level);
        Ok(())
    }
}

pub(super) fn check_target(caller: GmLevel, target: GmLevel) -> Result<(), ZoneError> {
    if target > caller {
        return Err(ZoneError::GmHigherTarget(target.as_u8()));
    }
    Ok(())
}
