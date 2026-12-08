//! Objective ownership, captures and score inputs.

use std::collections::BTreeMap;

use cs_storage::{CharId, WarInstance, WorldId, ZoneId};

use super::{
    State, Wars,
    data::{Definition, Destroy, Objective, ObjectiveKind},
    victory::Trigger,
};

#[derive(Clone)]
pub(super) struct Change {
    pub index: Option<u8>,
    pub owner: u8,
    pub name: String,
    pub notice: Option<String>,
    pub actor: String,
    pub clan: Option<String>,
    pub siege_monument: bool,
    pub offline_actor: Option<CharId>,
    pub nation: u8,
    pub captures: Option<u32>,
    pub closed_flag: Option<(ZoneId, u32)>,
}

pub(crate) struct ObjectiveCredit {
    pub killer_nation: u8,
    pub top_damager: Option<CharId>,
    pub top_nation: u8,
    pub top_name: String,
    pub top_clan: Option<String>,
}

pub(super) struct PendingMonument {
    war: u16,
    index: u8,
    opened: i64,
    credit: ObjectiveCredit,
}

impl Wars {
    pub(crate) async fn gm_objective(
        &self,
        ctx: &super::Context<'_>,
        id: u16,
        index: u8,
        nation: u8,
    ) -> (bool, String) {
        let result = self.set_objective_owner(ctx, id, index, nation).await;
        match result {
            Ok(Ok(())) => (true, format!("war {id} objective {index}")),
            Ok(Err(code)) => (false, code.into()),
            Err(error) => {
                tracing::warn!(war = id, index, %error, "objective owner was not committed");
                (false, "failed".into())
            }
        }
    }

    async fn set_objective_owner(
        &self,
        ctx: &super::Context<'_>,
        id: u16,
        index: u8,
        nation: u8,
    ) -> Result<Result<(), &'static str>, super::Error> {
        use cs_proto::{ServerMessage, WarObjectiveChange};
        let Some(world) = self.worlds.get(&ctx.world) else {
            return Ok(Err("not_found"));
        };
        let (Some(war), Some(objective)) = (
            self.data.definitions.get(&id),
            self.data.objectives.get(&id).and_then(|rows| rows.get(&index)),
        ) else {
            return Ok(Err("not_found"));
        };
        let _actor = world.actor.lock().await;
        let time = self.wall_time();
        self.resolve_monuments(ctx, world).await?;
        self.update_open_wars(ctx, world, time).await?;
        let Some(mut row) = world.state().active(id).cloned() else {
            return Ok(Err("not_open"));
        };
        let war = self.active_definition(war, &row);
        if !war.zones.contains(&objective.zone) {
            return Ok(Err("not_found"));
        }
        if nation != 0 && !self.nations(war).contains(&nation) {
            return Ok(Err("invalid"));
        }
        let previous = row.owners.insert(index, nation);
        if previous == Some(nation) {
            return Ok(Ok(()));
        }
        set_crossing_owner(&mut row, index, nation);
        let scores = self.calculate_scores(war, &row, time).await;
        let score_changed = scores != row.progress.scores;
        row.progress.scores = scores;
        self.write_instance(ctx, &row, None).await?;
        {
            let mut state = world.state();
            if let Some(current) = state.active(id) {
                // Keep a capture that arrived during the write for the next update.
                if current.owners.get(&index).copied() == previous {
                    current.owners.insert(index, nation);
                    set_crossing_owner(current, index, nation);
                }
                current.progress.scores.clone_from(&row.progress.scores);
                if let Some(decision) = self.decide(war, current, Trigger::Objective) {
                    state.decisions.entry(id).or_insert(decision);
                }
            }
        }
        self.broadcast(
            ctx,
            ServerMessage::WarObjectiveChange(WarObjectiveChange {
                war: id,
                index,
                owner: nation,
            }),
            |player| {
                player
                    .resident_zone()
                    .is_some_and(|zone| war.zones.contains(&zone))
            },
        );
        if score_changed {
            self.publish_score(ctx, world, war, &row);
        }
        Ok(Ok(()))
    }

    pub(crate) fn linked_npc_objective(
        &self,
        world: WorldId,
        zone: ZoneId,
        link: u32,
    ) -> Option<(u16, u8, bool)> {
        let state = self.worlds.get(&world)?.state();
        let war = self.open_in(&state, zone)?.id;
        let (index, row) = self.npc_objective(war, zone, link)?;
        Some((war, index, row.kind == ObjectiveKind::Keeper))
    }

    fn npc_objective(&self, war: u16, zone: ZoneId, link: u32) -> Option<(u8, &Objective)> {
        self.data.objectives.get(&war)?.iter().find_map(|(&index, row)| {
            (row.zone == zone
                && row.link == link
                && matches!(row.kind, ObjectiveKind::Keeper | ObjectiveKind::Monument))
            .then_some((index, row))
        })
    }

    pub(crate) fn monument_nation(&self, world: WorldId, zone: ZoneId, link: u32) -> Option<u8> {
        let state = self.worlds.get(&world)?.state();
        state
            .wars
            .instances
            .iter()
            .filter(|row| row.state != cs_storage::WarPhase::Closed)
            .find_map(|row| {
                let (index, objective) = self.npc_objective(row.war, zone, link)?;
                let war = self.active_definition(self.data.definitions.get(&row.war)?, row);
                (objective.kind == ObjectiveKind::Monument && war.zones.contains(&objective.zone))
                    .then(|| row.owners.get(&index).copied())
                    .flatten()
            })
    }

    pub(crate) fn destroy_objective(
        &self,
        world: WorldId,
        war: u16,
        index: u8,
        credit: ObjectiveCredit,
    ) -> Option<(cs_script::Value, u32)> {
        self.destroy_with_clan(world, war, index, credit, None)
    }

    pub(crate) fn destroy_with_clan(
        &self,
        world: WorldId,
        war: u16,
        index: u8,
        credit: ObjectiveCredit,
        clan: Option<cs_proto::SiegeClan>,
    ) -> Option<(cs_script::Value, u32)> {
        let definition = self.data.definitions.get(&war)?;
        let objective = self.data.objectives.get(&war)?.get(&index)?;
        let mut state = self.worlds.get(&world)?.state();
        let row = state.active(war)?;
        let definition = self.active_definition(definition, row);
        if !definition.zones.contains(&objective.zone) {
            return None;
        }
        let keeper = objective.kind == ObjectiveKind::Keeper;
        let ObjectiveCredit {
            killer_nation: nation,
            top_damager,
            top_nation,
            top_name,
            top_clan,
        } = credit;
        let is_castle_monument = self
            .castle_for_war(war)
            .is_some_and(|castle| castle.objective == Some(index));
        let previous_holder = row.progress.siege_holder;
        let owner = if is_castle_monument {
            let clan = clan.as_ref()?;
            row.progress.siege_holder = Some(clan.clan.clan);
            clan.nation
        } else if keeper {
            0
        } else if top_nation != 0 {
            top_nation
        } else {
            return None;
        };
        let previous = row.owners.insert(index, owner);
        let credit = if keeper { nation } else { owner };
        let mut captures = None;
        if (!keeper || objective.destroy == Destroy::OpenCrossing) && credit != 0 {
            row.progress.crossings.insert(index, credit);
        }
        if keeper && objective.destroy == Destroy::Count {
            if self.nations(definition).contains(&objective.owner) {
                increment(&mut row.progress.losses, objective.owner);
            }
            if nation != 0 {
                increment(&mut row.progress.keepers, nation);
            }
        }
        if (is_castle_monument || objective.destroy == Destroy::Capture) && credit != 0 {
            captures = Some(increment(&mut row.captures, credit));
        }
        let trigger = if keeper
            && previous.is_some_and(|owner| owner != 0 && owner != nation)
            && self.nations(definition).contains(&objective.owner)
        {
            Trigger::Keeper(nation)
        } else if captures.is_some() {
            Trigger::Capture(credit)
        } else {
            Trigger::Objective
        };
        let decision = self.decide(definition, row, trigger);
        let view = super::state::war_view(war, Some(row), crate::login::now());
        let mut change = Change::new(
            (previous != Some(owner) || (is_castle_monument && previous_holder != row.progress.siege_holder))
                .then_some(index),
            owner,
            Some(objective),
            top_name,
            credit,
            captures,
        );
        change.siege_monument = is_castle_monument;
        change.clan = clan.map(|clan| clan.clan.name).or(top_clan);
        if keeper && change.actor.is_empty() {
            change.offline_actor = top_damager;
        }
        state.objective_changes.entry(war).or_default().push(change);
        Self::record_objective(&mut state, war, decision);
        Some((view, objective.id))
    }

    pub(crate) fn defer_monument(&self, world: WorldId, war: u16, index: u8, credit: ObjectiveCredit) {
        let Some(world) = self.worlds.get(&world) else {
            return;
        };
        let mut state = world.state();
        if let Some(row) = state.active(war) {
            let opened = row.opened;
            state.pending_monuments.push_back(PendingMonument {
                war,
                index,
                opened,
                credit,
            });
        }
    }

    pub(super) async fn resolve_monuments(
        &self,
        ctx: &super::Context<'_>,
        world: &super::World,
    ) -> Result<(), super::Error> {
        let mut queue = std::mem::take(&mut world.state().pending_monuments);
        while let Some(mut death) = queue.pop_front() {
            let Some(id) = death.credit.top_damager else {
                continue;
            };
            let result = async { Ok::<_, super::Error>(ctx.storage.load_character(id)?.await?) }.await;
            let character = match result {
                Ok(character) => character,
                Err(error) => {
                    queue.push_front(death);
                    let mut state = world.state();
                    queue.append(&mut state.pending_monuments);
                    state.pending_monuments = queue;
                    return Err(error);
                }
            };
            let same_instance = world
                .state()
                .instance(death.war)
                .is_some_and(|row| row.opened == death.opened);
            if let Some(character) = character.filter(|character| character.world == ctx.world)
                && same_instance
            {
                death.credit.top_nation = character.nation;
                death.credit.top_name = character.name;
                self.destroy_objective(ctx.world, death.war, death.index, death.credit);
            }
        }
        Ok(())
    }

    pub(crate) fn capture_flag(
        &self,
        world: WorldId,
        zone: ZoneId,
        link: u32,
        nation: u8,
        actor: String,
    ) -> bool {
        let Some(world) = self.worlds.get(&world) else {
            return false;
        };
        let mut state = world.state();
        let Some(war) = self.open_in(&state, zone) else {
            return false;
        };
        if state.decisions.contains_key(&war.id) || !self.nations(war).contains(&nation) {
            return false;
        }
        let Some(row) = state.active(war.id).filter(|row| row.winner.is_none()) else {
            return false;
        };
        if !row.progress.flags.entry(zone).or_default().insert(link) {
            return false;
        }
        let objective = self
            .data
            .objectives
            .get(&war.id)
            .into_iter()
            .flatten()
            .find(|(_, row)| row.kind == ObjectiveKind::Flag && row.zone == zone && row.link == link);
        if let Some((&index, _)) = objective {
            row.owners.insert(index, nation);
            row.progress.crossings.insert(index, nation);
        }
        let count = increment(&mut row.captures, nation);
        let decision = self.decide(war, row, Trigger::Capture(nation));
        let mut change = Change::new(
            objective.map(|(&index, _)| index),
            nation,
            objective.map(|(_, row)| row),
            actor,
            nation,
            Some(count),
        );
        change.closed_flag = Some((zone, link));
        state.objective_changes.entry(war.id).or_default().push(change);
        Self::record_objective(&mut state, war.id, decision);
        true
    }

    pub(crate) fn flag_open(&self, world: WorldId, zone: ZoneId, link: u32) -> bool {
        let Some(world) = self.worlds.get(&world) else {
            return false;
        };
        let state = world.state();
        self.open_in(&state, zone)
            .and_then(|war| state.instance(war.id))
            .is_some_and(|row| {
                !row.progress
                    .flags
                    .get(&zone)
                    .is_some_and(|flags| flags.contains(&link))
            })
    }

    fn record_objective(state: &mut State, war: u16, decision: Option<(u8, super::victory::Victory)>) {
        state.dirty.insert(war);
        if let Some(decision) = decision {
            state.decisions.entry(war).or_insert(decision);
        }
    }

    pub(super) fn base_scores(&self, instance: &WarInstance) -> BTreeMap<u8, i32> {
        let mut scores = BTreeMap::<_, i32>::new();
        if let Some(objectives) = self.data.objectives.get(&instance.war) {
            for (&index, &owner) in &instance.owners {
                if let Some(row) = objectives.get(&index)
                    && owner != 0
                {
                    let score = scores.entry(owner).or_default();
                    *score = score.saturating_add(i32::from(row.points));
                }
            }
        }
        scores
    }

    pub(super) async fn calculate_scores(
        &self,
        war: &Definition,
        instance: &WarInstance,
        time: i64,
    ) -> BTreeMap<u8, i32> {
        let mut scores = self.base_scores(instance);
        let view = super::state::war_view(war.id, Some(instance), time);
        for nation in self.nations(war) {
            let extra = self
                .call_rule("war_score", &[view.clone(), cs_script::Value::Int(nation.into())])
                .await
                .and_then(|value| value.as_int().or_else(|| value.field("score")?.as_int()))
                .and_then(|value| i32::try_from(value).ok())
                .unwrap_or_default();
            let score = scores.entry(nation).or_default();
            *score = score.saturating_add(extra);
        }
        scores
    }
}

impl Change {
    fn new(
        index: Option<u8>,
        owner: u8,
        objective: Option<&Objective>,
        actor: String,
        nation: u8,
        captures: Option<u32>,
    ) -> Self {
        Self {
            index,
            owner,
            name: objective.and_then(|row| row.name.clone()).unwrap_or_default(),
            notice: objective.and_then(|row| row.notice.clone()),
            actor,
            clan: None,
            siege_monument: false,
            offline_actor: None,
            nation,
            captures,
            closed_flag: None,
        }
    }
}

fn set_crossing_owner(row: &mut WarInstance, index: u8, nation: u8) {
    if nation == 0 {
        row.progress.crossings.remove(&index);
    } else {
        row.progress.crossings.insert(index, nation);
    }
}

fn increment(counts: &mut BTreeMap<u8, u32>, nation: u8) -> u32 {
    let count = counts.entry(nation).or_default();
    *count = count.saturating_add(1);
    *count
}

impl Wars {
    pub(crate) fn player_death(
        &self,
        world: WorldId,
        zone: ZoneId,
        victim: (cs_storage::CharId, u8),
        killer: Option<(cs_storage::CharId, u8)>,
    ) -> Option<(
        u16,
        cs_script::Value,
        cs_script::Value,
        cs_script::Value,
        cs_script::Value,
    )> {
        let mut state = self.worlds.get(&world)?.state();
        let war = self.open_in(&state, zone)?.id;
        let row = state.active(war)?;
        let (victim, nation) = victim;
        let count = row.counts.entry(nation).or_default();
        count.dead = count.dead.saturating_add(1);
        let tally = row.tallies.entry(victim).or_default();
        tally.nation = nation;
        tally.deaths = tally.deaths.saturating_add(1);
        let victim_tally = super::points::tally_view(*tally);
        let context = killer.map(|(killer, nation)| {
            let count = row.counts.entry(nation).or_default();
            count.kills = count.kills.saturating_add(1);
            let tally = row.tallies.entry(killer).or_default();
            tally.nation = nation;
            tally.kills = tally.kills.saturating_add(1);
            let killer_tally = super::points::tally_view(*tally);
            let view = super::state::war_view(war, Some(row), crate::login::now());
            (killer, view, killer_tally)
        });
        state.dirty.insert(war);
        context.map(|(killer, view, killer_tally)| {
            let pair =
                state
                    .pairs
                    .entry(war)
                    .or_default()
                    .record(killer, victim, tokio::time::Instant::now());
            (war, view, killer_tally, victim_tally, pair)
        })
    }

    pub(crate) fn tally_points(
        &self,
        world: WorldId,
        war: u16,
        target: cs_storage::CharId,
        nation: u8,
        delta: i32,
    ) {
        if delta <= 0 {
            return;
        }
        let Some(world) = self.worlds.get(&world) else {
            return;
        };
        let mut state = world.state();
        if let Some(row) = state.active(war) {
            let tally = row.tallies.entry(target).or_default();
            tally.nation = nation;
            tally.points = tally.points.saturating_add(i64::from(delta));
            state.dirty.insert(war);
        }
    }
}
