//! WAR-040 to WAR-044 zone listener and award delivery.

use std::collections::BTreeMap;

use cs_proto::{EntityId, InventoryReason};
use cs_script::Value;
use cs_storage::CharId;

use crate::war::points::{self, Adjustment};
use crate::zone::{
    Command, Zone, ZoneError, ZoneHandle,
    kills::{KillEvent, Killer, Victim},
};

impl Zone {
    pub(in crate::zone) fn war_kill_event(&mut self, event: &KillEvent) {
        match &event.victim {
            Victim::Player {
                entity,
                character,
                nation,
            } => self.war_player_killed(event, *entity, (*character, *nation)),
            Victim::Npc { entity, .. } => self.war_npc_killed(event, *entity),
        }
    }

    fn war_player_killed(&mut self, event: &KillEvent, victim: EntityId, victim_id: (CharId, u8)) {
        if event.duel {
            return;
        }
        if let Some(awards_done) = self
            .simulation
            .wars
            .queue_commander_death(self.world, victim_id.0)
        {
            self.commander_death_completions.push(awards_done);
        }
        if let Some(clans) = self.simulation.clans(self.world)
            && let Some(striker) = event.last_striker
        {
            clans.record_war_kill(striker, victim_id.0);
        }
        let killer = event.last_striker.zip(self.war_striker_nation(event));
        let context = self
            .simulation
            .wars
            .player_death(self.world, event.zone, victim_id, killer);
        let Some(character) = event.last_striker else {
            return;
        };
        if !(self.rules.is_scripted("kill_points") || self.rules.is_scripted("kill_money")) {
            return;
        }
        let (Some(killer_view), Some(victim_view)) = (
            self.war_striker_view(event, character),
            self.entity_view(victim).ok().flatten(),
        ) else {
            return;
        };
        let in_enemy_home = killer_view
            .field("in_enemy_home")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let party = self
            .loot_party(character)
            .map_or(Value::Nil, |party| party.death_view(self, event.position));
        let (war, war_view, killer_tally, victim_tally, pair) = context.map_or(
            (None, Value::Nil, Value::Nil, Value::Nil, Value::Nil),
            |(war, view, killer, victim, pair)| (Some(war), view, killer, victim, pair),
        );
        let args = [Value::record([
            ("killer", killer_view),
            ("victim", victim_view.value()),
            ("zone", Value::Int(event.zone.into())),
            ("war", war_view),
            ("in_enemy_home", Value::Bool(in_enemy_home)),
            ("party", party),
            ("killer_tally", killer_tally),
            ("victim_tally", victim_tally),
            ("pair", pair),
        ])];
        let mut awards = BTreeMap::<_, Vec<_>>::new();
        for (id, amount) in points::awards(self.rules.call_override("kill_points", &args)) {
            if let Ok(amount) = i32::try_from(amount) {
                awards.entry(id).or_default().push(Adjustment::Points(amount));
            }
        }
        for (id, amount) in points::awards(self.rules.call_override("kill_money", &args)) {
            awards.entry(id).or_default().push(Adjustment::Money(amount));
        }
        self.war_awards(war, awards);
    }

    fn war_striker_nation(&self, event: &KillEvent) -> Option<u8> {
        let character = event.last_striker?;
        if let Some(Killer::Player {
            character: id,
            nation,
            ..
        }) = event.killer
            && id == character
        {
            return Some(nation);
        }
        event
            .striker_view
            .as_ref()
            .and_then(|view| u8::try_from(view.value().field("nation")?.as_int()?).ok())
            .or_else(|| {
                self.simulation
                    .session_by_character(self.world, character)
                    .map(|session| session.nation)
            })
    }

    fn war_striker_view(&self, event: &KillEvent, character: CharId) -> Option<Value> {
        if let Some(player) = self.resident_in_zone(character) {
            return self
                .entity_view(player.spawn.id)
                .ok()
                .flatten()
                .map(|view| view.value());
        }
        let Value::View(view) = event.striker_view.as_ref()?.value() else {
            return None;
        };
        let Some(session) = self.simulation.session_by_character(self.world, character) else {
            return Some(Value::View(view));
        };
        let (zone, position) = {
            let state = session.state.borrow();
            (state.zone, state.position)
        };
        let fields = [
            ("zone", Value::Int(zone.into())),
            (
                "position",
                Value::List(
                    position
                        .into_iter()
                        .map(|coordinate| Value::Real(coordinate.into()))
                        .collect(),
                ),
            ),
        ];
        let view = cs_script::View::new(
            view.fields()
                .map(|(name, value)| (name, value.clone()))
                .chain(fields),
        );
        Some(Value::View(
            self.simulation.wars.entity_view(self.world, zone, view),
        ))
    }

    fn war_npc_killed(&mut self, event: &KillEvent, victim: EntityId) {
        let link = if self.npcs.entities.contains_key(&victim) {
            self.war_npc_links.get(&victim).copied()
        } else {
            // A zero-corpse, non-respawning spawn has already left the NPC table.
            self.war_npc_links.remove(&victim)
        };
        let objective = link.and_then(|link| {
            self.simulation
                .wars
                .linked_npc_objective(self.world, event.zone, link)
        });
        let mut awards = BTreeMap::<_, Vec<_>>::new();
        if let Some(input) = &event.experience_input
            && self.rules.is_scripted("npc_points")
        {
            for (id, amount) in points::awards(self.rules.call_override("npc_points", &input.args())) {
                if let Ok(amount) = i32::try_from(amount) {
                    awards.entry(id).or_default().push(Adjustment::Points(amount));
                }
            }
        }
        let war = self.simulation.wars.open_id(self.world, event.zone);
        if let Some((objective_war, index, keeper)) = objective {
            let top = points::top_damager(&event.damage_list);
            let top_session = top.and_then(|id| self.simulation.session_by_character(self.world, id));
            let nation = self.war_striker_nation(event).unwrap_or_default();
            let (top_nation, top_name) =
                top_session.map_or((0, String::new()), |player| (player.nation, player.name()));
            let clans = self.simulation.clans(self.world);
            let top_clan = top.and_then(|id| clans?.tag(id).clan.map(|clan| clan.name));
            let credit = crate::war::ObjectiveCredit {
                killer_nation: nation,
                top_damager: top,
                top_nation,
                top_name,
                top_clan,
            };
            if self.simulation.wars.is_castle_monument(objective_war, index) {
                let clan = top.and_then(|id| {
                    let clans = clans?;
                    clans.siege_clan(clans.membership(id)?.clan)
                });
                self.simulation
                    .wars
                    .destroy_with_clan(self.world, objective_war, index, credit, clan);
            } else if !keeper && top_nation == 0 && top.is_some() {
                self.simulation
                    .wars
                    .defer_monument(self.world, objective_war, index, credit);
            } else if let Some((view, id)) =
                self.simulation
                    .wars
                    .destroy_objective(self.world, objective_war, index, credit)
                && keeper
            {
                self.keeper_awards(
                    event,
                    top,
                    view,
                    (id, index, link.unwrap_or_default()),
                    &mut awards,
                );
            }
        }
        self.war_awards(war, awards);
    }

    fn keeper_awards(
        &self,
        event: &KillEvent,
        top: Option<CharId>,
        view: Value,
        objective: (u32, u8, u32),
        awards: &mut BTreeMap<CharId, Vec<Adjustment>>,
    ) {
        if !self.rules.is_scripted("keeper_reward") {
            return;
        }
        let top_view = top
            .and_then(|id| self.resident_in_zone(id))
            .and_then(|player| self.entity_view(player.spawn.id).ok().flatten())
            .map_or(Value::Nil, |view| view.value());
        let party = top
            .and_then(|id| self.loot_party(id))
            .map_or(Value::Nil, |party| party.death_view(self, event.position));
        let objective = Value::View(cs_script::View::new([
            ("id", Value::Int(objective.0.into())),
            ("index", Value::Int(objective.1.into())),
            ("link", Value::Int(objective.2.into())),
        ]));
        let Some(Value::List(entries)) = self
            .rules
            .call_override("keeper_reward", &[view, objective, top_view, party])
        else {
            return;
        };
        for entry in entries {
            let award = || {
                Some((
                    points::character_id(&entry.field("player")?)?,
                    entry.field("coins")?.as_int()?,
                    i32::try_from(entry.field("points")?.as_int()?).ok()?,
                ))
            };
            if let Some((id, coins, np)) = award() {
                awards
                    .entry(id)
                    .or_default()
                    .extend([Adjustment::Money(coins), Adjustment::Points(np)]);
            }
        }
    }

    fn war_awards(&mut self, war: Option<u16>, awards: BTreeMap<CharId, Vec<Adjustment>>) {
        for (id, awards) in awards {
            if self.resident_in_zone(id).is_some() {
                self.war_adjustments.push((id, war, awards));
                continue;
            }
            let simulation = self.simulation.clone();
            let world = self.world;
            tokio::spawn(async move {
                if let Some(session) = simulation.session_by_character(world, id) {
                    if let Some(zone) = session
                        .resident_zone()
                        .and_then(|zone| simulation.zone(world, zone))
                        && let Err(error) = zone.war_adjust(id, war, awards).await
                    {
                        tracing::warn!(character = %id, %error, "war kill award did not complete");
                    }
                } else if let Err(error) = simulation
                    .wars
                    .adjust_offline(&simulation, world, id, war, &awards)
                    .await
                {
                    tracing::warn!(character = %id, %error, "offline war kill award did not complete");
                }
            });
        }
    }

    pub(in crate::zone) async fn finish_war_awards(&mut self) {
        for (id, war, awards) in std::mem::take(&mut self.war_adjustments) {
            if let Err(error) = self.finish_war_adjustment(id, war, &awards).await {
                tracing::warn!(character = %id, %error, "war kill award did not complete");
            }
        }
        for awards_done in self.commander_death_completions.drain(..) {
            awards_done.send_replace(true);
        }
    }

    pub(in crate::zone) async fn finish_war_adjustment(
        &mut self,
        id: CharId,
        war: Option<u16>,
        awards: &[Adjustment],
    ) -> Result<(), ZoneError> {
        let entity = self.entity(id)?;
        let simulation = self.simulation.clone();
        let mut standing_changed = false;
        let view = if awards
            .iter()
            .any(|award| matches!(award, Adjustment::Points(delta) if *delta > 0))
        {
            self.entity_view(entity)
                .ok()
                .flatten()
                .map_or(Value::Nil, |view| view.value())
        } else {
            Value::Nil
        };
        let player = self.residents.get_mut(&entity).ok_or(ZoneError::Missing)?;
        if player.inventory.transfer_pending {
            return Err(ZoneError::InventoryBusy);
        }
        for &award in awards {
            let payout = simulation
                .wars
                .adjust_character(&simulation, &player.character, &view, award)
                .await
                .map_err(|error| {
                    tracing::debug!(character = %id, %error, "war adjustment refused");
                    ZoneError::InventoryBusy
                })?;
            if let Some(payout) = payout {
                let old = player.character.state.standing;
                let money_changed = payout.money != player.character.state.money;
                player.character.state.item_revision += 1;
                player.character.state.standing = payout.standing;
                player.character.state.money = payout.money;
                if money_changed {
                    let slots = player.character.state.inventory.clone();
                    player.publish_inventory(
                        &simulation.inventory,
                        &self.rules,
                        &slots,
                        InventoryReason::War,
                        None,
                    );
                } else {
                    player.publish_snapshot();
                }
                if old.points != payout.standing.points || old.points_month != payout.standing.points_month {
                    simulation.stats.refresh_point_stats(
                        &player.character,
                        &mut player.rule_stats,
                        &mut player.stats,
                    );
                    player.send_stats();
                }
                if payout.title_changed {
                    standing_changed = true;
                }
            }
            if let (Some(war), Adjustment::Points(delta)) = (war, award) {
                simulation
                    .wars
                    .tally_points(self.world, war, id, player.character.nation, delta);
            }
        }
        if standing_changed {
            self.refresh_war_standing(id);
        }
        Ok(())
    }
}

impl ZoneHandle {
    pub(crate) async fn war_adjust(
        &self,
        id: CharId,
        war: Option<u16>,
        awards: Vec<Adjustment>,
    ) -> Result<(), ZoneError> {
        self.request(|reply| Command::WarAdjust(id, war, awards, reply))
            .await?
    }

    pub(crate) async fn war_reward(
        &self,
        commit: cs_storage::WarCommit,
        reward: cs_storage::WarReward,
    ) -> Result<(), crate::war::Error> {
        self.request(|reply| Command::WarReward(Box::new((commit, reward)), reply))
            .await
            .map_err(|_| crate::war::Error::RewardBusy)?
    }
}

impl Zone {
    pub(in crate::zone) async fn finish_war_reward(
        &mut self,
        commit: cs_storage::WarCommit,
        reward: cs_storage::WarReward,
    ) -> Result<(), crate::war::Error> {
        use crate::war::Error;
        let entity = self.entity(reward.character).map_err(|_| Error::RewardBusy)?;
        let player = self
            .residents
            .get(&entity)
            .filter(|player| !player.inventory.transfer_pending && !player.frozen)
            .ok_or(Error::RewardBusy)?;
        let simulation = &self.simulation;
        let profile = &simulation.inventory;
        let view = player.inventory_rule_view();
        let capacity =
            crate::zone::inventory::capacity(profile, &self.rules, profile.custom_capacity.then_some(&view));
        let payout = simulation
            .wars
            .plan_payout(
                &simulation.storage,
                profile,
                &reward,
                crate::inventory::ItemPlayer {
                    character: &player.character,
                    rule_view: view.clone(),
                    rules: Some(&self.rules),
                    familiar: Some(&player.familiar),
                },
                capacity,
            )
            .await?;
        let payout = simulation
            .wars
            .commit_payout(simulation, commit, &reward, payout, &view)
            .await?;
        let player = self.residents.get_mut(&entity).ok_or(Error::RewardBusy)?;
        let previous = player.character.state.inventory.clone();
        let old = player.character.state.standing;
        let state = &mut player.character.state;
        state.item_revision = payout.previous_revision.saturating_add(1);
        state.money = payout.money;
        state.standing = payout.standing;
        if let Some(inventory) = payout.inventory {
            state.inventory = inventory.into();
        }
        player.publish_inventory(profile, &self.rules, &previous, InventoryReason::War, None);
        if old != player.character.state.standing {
            simulation.stats.refresh_point_stats(
                &player.character,
                &mut player.rule_stats,
                &mut player.stats,
            );
            player.send_stats();
        }
        Ok(())
    }
}
