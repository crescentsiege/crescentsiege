//! Participation and recoverable WAR-062 grants.

use std::collections::BTreeMap;

use cs_script::{Value, View};
use cs_storage::{
    CharId, Character, WarCommit, WarInstance, WarPayout, WarReward, WarRewardItem, WorldId, ZoneId,
};
use tokio::time::Instant;

use crate::inventory::{ItemPlayer, check_weight, from_slots, initial_item};
use crate::zone::ZoneSession;

use super::{
    Wars, World,
    data::Definition,
    state::{Context, Error, war_view},
};

#[derive(Clone, Copy)]
pub(super) struct Presence {
    pub since: Instant,
    pub nation: u8,
}

impl Wars {
    pub(crate) fn war_present(&self, world: WorldId, zone: ZoneId, character: CharId, nation: u8) {
        let Some(world) = self.worlds.get(&world) else {
            return;
        };
        let mut state = world.state();
        if let Some(war) = self.open_in(&state, zone)
            && self.nations(war).contains(&nation)
        {
            state
                .present
                .entry(war.id)
                .or_default()
                .entry(character)
                .or_insert(Presence {
                    since: self.instant(),
                    nation,
                });
        }
    }

    pub(crate) fn war_departed(&self, world: WorldId, zone: ZoneId, character: CharId) {
        let Some(world) = self.worlds.get(&world) else {
            return;
        };
        let mut state = world.state();
        let Some(war) = self.open_in(&state, zone) else {
            return;
        };
        if let Some(presence) = state
            .present
            .get_mut(&war.id)
            .and_then(|players| players.remove(&character))
            && let Some(row) = state.active(war.id)
            && credit_time(row, character, presence, self.instant())
        {
            state.dirty.insert(war.id);
        }
    }

    pub(super) fn accrue_time(&self, world: &World, war: u16, now: Instant, finish: bool) {
        let mut state = world.state();
        let Some(mut present) = state.present.remove(&war) else {
            return;
        };
        if let Some(row) = state.active(war) {
            let mut changed = false;
            for (&id, presence) in &mut present {
                if finish || now.saturating_duration_since(presence.since).as_secs() >= 1 {
                    changed |= credit_time(row, id, *presence, now);
                    presence.since = now;
                }
            }
            if changed {
                state.dirty.insert(war);
            }
            state.present.insert(war, present);
        }
    }

    pub(super) async fn rewards(
        &self,
        ctx: &Context<'_>,
        world: &World,
        war: &Definition,
        instance: &mut WarInstance,
        time: i64,
    ) -> Result<(), Error> {
        if instance.progress.reward_snapshot.is_none() {
            let scripted = if let Some(rules) = &self.rules {
                rules.lock().await.is_scripted("war_reward")
            } else {
                false
            };
            if !scripted {
                return Ok(());
            }
            let rewards = Some(self.snapshot_rewards(ctx, war, instance, time).await?);
            if instance.state == cs_storage::WarPhase::Open {
                *instance = self
                    .checkpoint_opening(ctx, world, war.id, |current| {
                        current.progress.reward_snapshot.clone_from(&rewards);
                    })
                    .await?;
            } else {
                instance.progress.reward_snapshot = rewards;
                self.persist(ctx, world, instance, None).await?;
            }
        }
        while let Some(reward) = instance
            .progress
            .reward_snapshot
            .as_ref()
            .and_then(|rewards| rewards.get(instance.progress.reward_cursor))
            .cloned()
        {
            let mut next = world
                .state()
                .active(war.id)
                .cloned()
                .unwrap_or_else(|| instance.clone());
            acknowledge_reward(&mut next, &reward);
            let commit = WarCommit {
                world: ctx.world,
                instance: next.clone(),
                result: None,
                results_kept: self.data.results_kept,
                payout: None,
            };
            match ctx.simulation.session_by_character(ctx.world, reward.character) {
                Some(session) => {
                    let zone = session
                        .resident_key()
                        .and_then(|zone| ctx.simulation.zone_at(ctx.world, zone))
                        .ok_or(Error::RewardBusy)?;
                    zone.war_reward(commit, reward.clone()).await?;
                }
                None => {
                    let entry = self.character_entry(reward.character);
                    let _offline_payout = entry.lock().await;
                    if ctx.simulation.selecting_or_present(ctx.world, reward.character) {
                        return Err(Error::RewardBusy);
                    }
                    if let Some(character) = ctx
                        .storage
                        .load_character(reward.character)?
                        .await?
                        .filter(|character| character.world == ctx.world && character.deleted_at.is_none())
                    {
                        let view = self.character_view(ctx.simulation, &character, false).await?;
                        let payout = self
                            .plan_payout(
                                ctx.storage,
                                &ctx.simulation.inventory,
                                &reward,
                                ItemPlayer {
                                    character: &character,
                                    rule_view: view.clone(),
                                    rules: None,
                                    familiar: None,
                                },
                                ctx.simulation.inventory.default_capacity,
                            )
                            .await?;
                        self.commit_payout(ctx.simulation, commit, &reward, payout, &view)
                            .await?;
                    } else {
                        ctx.storage.commit_war(commit)?.await?;
                    }
                }
            }
            let mut state = world.state();
            if let Some(current) = state.active(war.id) {
                acknowledge_reward(current, &reward);
                *instance = current.clone();
            } else {
                state.set_instance(next.clone());
                *instance = next;
            }
        }
        Ok(())
    }

    async fn snapshot_rewards(
        &self,
        ctx: &Context<'_>,
        war: &Definition,
        instance: &WarInstance,
        time: i64,
    ) -> Result<Vec<WarReward>, Error> {
        let sessions: BTreeMap<_, _> = ctx
            .simulation
            .world_sessions(ctx.world)
            .into_iter()
            .map(|session| (session.char_id, session))
            .collect();
        let nations = self.nations(war);
        let mut candidates: BTreeMap<_, _> = instance
            .tallies
            .iter()
            .filter(|(_, tally)| tally.seconds >= war.reward_min_seconds)
            .map(|(&id, &tally)| (id, tally))
            .collect();
        if war.reward_online {
            for (&id, session) in &sessions {
                if nations.contains(&session.nation) && !instance.tallies.contains_key(&id) {
                    candidates.insert(id, Default::default());
                }
            }
        }
        let mut rewards = Vec::new();
        for (id, tally) in candidates {
            let session = sessions.get(&id);
            let Some(mut character) = ctx
                .storage
                .load_character(id)?
                .await?
                .filter(|character| character.world == ctx.world && character.deleted_at.is_none())
            else {
                continue;
            };
            if let Some(session) = session {
                character.state = session.state.borrow().clone();
            }
            let live_view = if let Some(zone) = session
                .and_then(ZoneSession::resident_key)
                .and_then(|zone| ctx.simulation.zone_at(ctx.world, zone))
            {
                zone.party_rule_view(id).await
            } else {
                None
            };
            let view = match live_view {
                Some(Value::View(view)) => Value::View(View::new(
                    view.fields()
                        .map(|(key, value)| (key, value.clone()))
                        .chain([("online", Value::Bool(true))]),
                )),
                _ => {
                    self.character_view(ctx.simulation, &character, session.is_some())
                        .await?
                }
            };
            let outcome = if instance.progress.cleared {
                "cleared"
            } else {
                match instance.winner {
                    None => "draw",
                    Some(winner) if winner == character.nation => "won",
                    Some(_) => "lost",
                }
            };
            let args = [
                war_view(war.id, Some(instance), time),
                view,
                Value::enum_name(outcome),
                instance
                    .progress
                    .decided_by
                    .as_ref()
                    .map_or(Value::Nil, |kind| Value::enum_name(kind.as_str())),
                super::points::tally_view(tally),
            ];
            if let Some(value) = self.call_rule("war_reward", &args).await
                && let Some(reward) = reward_value(id, character.nation, &value)
            {
                rewards.push(reward);
            }
        }
        Ok(rewards)
    }

    pub(crate) async fn character_view(
        &self,
        simulation: &crate::zone::Simulation,
        character: &Character,
        online: bool,
    ) -> Result<Value, Error> {
        let projected = simulation
            .stats
            .view(character, 0)
            .await
            .map_err(|_| Error::RewardBusy)?;
        let source = crate::zone::rules::player_view(
            character,
            &projected.spawn,
            &projected.rule_stats,
            cs_storage::GmLevel::Player,
            "standing",
        );
        let Value::View(view) = source.value() else {
            return Err(Error::RewardBusy);
        };
        let view = View::new(view.fields().map(|(key, value)| (key, value.clone())).chain([
            ("online", Value::Bool(online)),
            ("hp", Value::Int(character.state.hp.into())),
        ]));
        Ok(Value::View(self.entity_view(
            character.world,
            character.state.zone,
            view,
        )))
    }

    pub(crate) async fn commit_payout(
        &self,
        simulation: &crate::zone::Simulation,
        mut commit: WarCommit,
        reward: &WarReward,
        mut payout: WarPayout,
        view: &Value,
    ) -> Result<WarPayout, Error> {
        let share = self.prepare_share(
            simulation,
            commit.world,
            view,
            super::Adjustment::Points(reward.points),
            &mut payout,
        )?;
        let mut durable = payout.clone();
        if let (Some(area), Some(slots)) = (simulation.inventory.companion_area(), durable.inventory.as_mut())
        {
            slots.retain(|slot| slot.place.area != area);
        }
        commit.payout = Some(durable);
        super::points::finish_award(simulation.storage.commit_war(commit), share).await?;
        Ok(payout)
    }

    pub(crate) async fn plan_payout(
        &self,
        storage: &cs_storage::StorageHandle,
        profile: &crate::inventory::InventoryProfile,
        reward: &WarReward,
        player: ItemPlayer<'_>,
        capacity: u32,
    ) -> Result<WarPayout, Error> {
        let character = player.character;
        let world = character.world;
        let mut standing = character.state.standing;
        self.normalise_month(world, &mut standing);
        if reward.points != 0 {
            self.data.points.apply(&mut standing, reward.points);
        }
        let mut payout = WarPayout {
            character: character.id,
            previous_revision: character.state.item_revision,
            previous_points: character.state.standing.points,
            clan_change: None,
            standing,
            title_changed: false,
            money: super::points::money_after(character.state.money, reward.money, profile.money_max),
            inventory: None,
            requires_absent: Vec::new(),
            pending: crate::zone::pending_state(character, profile.companion_area()),
        };
        if reward.items.is_empty() {
            return Ok(payout);
        }
        let mut places = from_slots(&character.state.inventory);
        for item in &reward.items {
            if item.unless_held
                && (places.values().any(|held| held.item == item.item)
                    || storage.war_item_held(world, character.id, item.item)?.await?)
            {
                continue;
            }
            let Some(template) = profile.catalog.resolve(item.item) else {
                tracing::warn!(character = %character.id, item = item.item, "war reward item has no template");
                continue;
            };
            let template = initial_item(template, crate::login::now().max(0) as u64);
            let plan = profile
                .plan_put(&places, &template, item.count, &player, None)
                .and_then(|plan| {
                    check_weight(
                        profile.weight(
                            &plan.places,
                            player.familiar.is_some_and(|familiar| familiar.summoned()),
                        ),
                        capacity,
                    )?;
                    Ok(plan)
                });
            let Ok(plan) = plan else {
                // WAR-062: the clan/social wave supplies the transactional system-letter fallback.
                tracing::warn!(character = %character.id, item = item.item, "war reward item did not fit");
                continue;
            };
            let mut serials = storage.reserve_item_serials(world)?.await?;
            places = plan
                .finish(|count| {
                    let ids: Vec<_> = serials
                        .by_ref()
                        .take(count)
                        .map(|counter| (u64::from(world) << 48) | counter)
                        .collect();
                    (ids.len() == count)
                        .then_some(ids)
                        .ok_or(crate::inventory::ItemError::Other)
                })
                .map_err(|_| Error::RewardBusy)?;
            if item.unless_held {
                payout.requires_absent.push(item.item);
            }
        }
        let slots = crate::inventory::into_slots(places);
        if slots.as_slice() != character.state.inventory.as_ref() {
            payout.inventory = Some(slots);
        }
        Ok(payout)
    }
}

fn acknowledge_reward(instance: &mut WarInstance, reward: &WarReward) {
    instance.progress.reward_cursor += 1;
    if reward.points > 0 {
        let tally = instance
            .tallies
            .entry(reward.character)
            .or_insert_with(|| cs_storage::WarTally {
                nation: reward.nation,
                ..Default::default()
            });
        tally.points = tally.points.saturating_add(i64::from(reward.points));
    }
}

fn reward_value(character: CharId, nation: u8, value: &Value) -> Option<WarReward> {
    let points = i32::try_from(value.field("points")?.as_int()?).ok()?;
    let money = value.field("money")?.as_int()?;
    let Value::List(items) = value.field("items")? else {
        return None;
    };
    let items: Vec<_> = items
        .into_iter()
        .filter_map(|item| {
            Some(WarRewardItem {
                item: u32::try_from(item.field("item")?.as_int()?).ok()?,
                count: u32::try_from(item.field("count")?.as_int()?).ok()?,
                unless_held: item.field("unless_held")?.as_bool()?,
            })
        })
        .collect();
    (points != 0 || money != 0 || !items.is_empty()).then_some(WarReward {
        character,
        nation,
        points,
        money,
        items,
    })
}

fn credit_time(row: &mut WarInstance, character: CharId, presence: Presence, now: Instant) -> bool {
    let elapsed = now
        .saturating_duration_since(presence.since)
        .as_millis()
        .min(u128::from(u64::MAX)) as u64;
    if elapsed == 0 {
        return false;
    }
    let time = row.progress.presence_ms.entry(character).or_insert_with(|| {
        row.tallies
            .get(&character)
            .map_or(0, |tally| u64::from(tally.seconds) * 1_000)
    });
    *time = time.saturating_add(elapsed);
    let tally = row.tallies.entry(character).or_default();
    tally.nation = presence.nation;
    tally.seconds = (*time / 1_000).min(u64::from(u32::MAX)) as u32;
    true
}
