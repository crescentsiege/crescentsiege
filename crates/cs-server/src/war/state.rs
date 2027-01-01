//! The world actor advances and durably acknowledges war transitions (WAR-010 to WAR-016).

use crate::notice_args::{plain_arg, string_id_arg};
use std::{collections::BTreeMap, time::Duration};

use cs_proto::{self as proto, ServerMessage, WkcCode};
use cs_script::{Value, View};
use cs_storage::{
    EnqueueError, ReplyError, StorageHandle, WarCommit, WarInstance, WarPhase, WarResult, WorldId, ZoneId,
};

use crate::zone::{Simulation, ZoneMaps, ZoneSession};

use super::{
    Clock, State, Wars, World,
    data::{Action, Definition, Kind, Notice, Step},
};

pub(super) enum OpenSiege {
    Registered,
    Scheduled(i64),
    Assault(u32),
}

pub(crate) const TICK: Duration = Duration::from_millis(250);
const SECONDS_PER_HOUR: i64 = 3_600;

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error(transparent)]
    Enqueue(#[from] EnqueueError),
    #[error(transparent)]
    Reply(#[from] ReplyError),
    #[error("a war reward recipient is between zones or has a pending item transfer")]
    RewardBusy,
    #[error("unexpected ruler storage reply")]
    RulerStorage,
    #[error("clan points change refused with {0:?}")]
    ClanPoints(cs_proto::SocialCode),
    #[error("missing instance for wave war {0}")]
    WaveInstance(u16),
    #[error("missing open instance for event war {0}")]
    OpeningInstance(u16),
    #[error(transparent)]
    Clan(#[from] crate::clans::api::ClanError),
    #[error("storage returned an unexpected moderation reply")]
    ModerationReply,
    #[error("storage returned an unexpected arena escrow reply")]
    ArenaReply,
}

pub(crate) struct Context<'a> {
    pub world: WorldId,
    pub storage: &'a StorageHandle,
    pub simulation: &'a Simulation,
    pub maps: &'a ZoneMaps,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StepMode {
    Timed,
    EarlyEnd,
    Recovery,
}

impl Wars {
    pub(crate) async fn restore(&self, ctx: &Context<'_>) -> Result<(), Error> {
        let Some(world) = self.worlds.get(&ctx.world) else {
            return Ok(());
        };
        let mut clock = world.actor.lock().await;
        clock.last_clock_hour = self.wall_time().div_euclid(SECONDS_PER_HOUR);
        self.prepare_battle_places(ctx, world);
        self.recover_arena_escrow(ctx).await?;
        self.load_battle_returns(ctx, world).await?;
        self.restore_castles(ctx, world).await?;
        self.restore_rulers(ctx, world).await?;
        Self::restore_detentions(ctx, world).await?;
        Self::restore_mutes(ctx, world).await?;
        let mut stored = ctx.storage.stored_wars(ctx.world)?.await?;
        if self.data.definitions.is_empty() {
            // SES-011 (Q-2066): the realm's last winner stands even when the content defines no war.
            world.state().wars.realm_last_winner = stored.realm_last_winner;
            return self.advance(ctx, world, &mut clock, self.wall_time()).await;
        }
        self.war_board_history(ctx, world, std::mem::take(&mut stored.board_results));
        let time = self.wall_time();
        for instance in &mut stored.instances {
            if !self.data.definitions.contains_key(&instance.war) {
                continue;
            }
            let lost = instance.progress.waves_live;
            if lost != 0 {
                super::waves::lose_copies(&mut instance.progress, lost);
                self.write_instance(ctx, instance, None).await?;
            }
            if must_finish(instance, time) {
                clock.recovering.insert(instance.war);
            }
        }
        world.state().wars = stored;
        self.restore_commanders(ctx, world).await?;
        for war in self
            .data
            .definitions
            .values()
            .filter(|war| war.kind == Kind::Event)
        {
            self.refresh_event_marks(ctx, world, war).await;
        }
        self.advance(ctx, world, &mut clock, time).await
    }

    pub(crate) async fn tick(&self, ctx: &Context<'_>) {
        if self.stopping() {
            return;
        }
        let Some(world) = self.worlds.get(&ctx.world) else {
            return;
        };
        let mut clock = world.actor.lock().await;
        let time = self.wall_time();
        let hour = time.div_euclid(SECONDS_PER_HOUR);
        if hour > clock.last_clock_hour {
            clock.last_clock_hour = hour;
            let message = self.server_clock_at(time);
            for player in ctx.simulation.world_sessions(ctx.world) {
                player.send_if_resident(message.clone());
            }
        }
        if let Err(error) = self.advance(ctx, world, &mut clock, time).await {
            tracing::warn!(world = ctx.world, %error, "war tick could not complete");
        }
    }

    async fn advance(
        &self,
        ctx: &Context<'_>,
        world: &World,
        clock: &mut Clock,
        time: i64,
    ) -> Result<(), Error> {
        self.tick_battles(ctx, world).await;
        self.tick_rulers(ctx, world, time).await?;
        self.tick_duels(ctx, world).await;
        self.tick_arenas(ctx, world).await;
        self.question_timeouts(ctx, world);
        Self::place_detentions(ctx, world).await;
        self.sweep_reports(ctx, world, clock, time).await?;
        self.reset_month(ctx, world, clock, time).await?;
        for war in self.data.definitions.values() {
            self.accrue_time(world, war.id, self.instant(), false);
        }
        self.resolve_monuments(ctx, world).await?;
        self.update_open_wars(ctx, world, time).await?;
        self.commander_deaths(ctx, world).await?;
        self.refresh_war_board(ctx, world).await?;
        Self::send_pending_home(ctx, world).await;
        for war in self.data.definitions.values() {
            self.apply_wave_removals(ctx, world, war).await?;
            let Some(mut instance) = world.state().instance(war.id).cloned() else {
                continue;
            };
            let war = self.active_definition(war, &instance);
            let recovering = clock.recovering.contains(&war.id);
            if instance.state == WarPhase::Open {
                if recovering
                    || instance.scheduled_end.is_some_and(|end| time >= end)
                    || (war.close_on_victory && (instance.winner.is_some() || instance.progress.cleared))
                {
                    self.begin_closing(ctx, world, war, &mut instance, time, recovering)
                        .await?;
                } else {
                    self.count_if_due(ctx, world, clock, war);
                    if self
                        .opening_steps(ctx, world, clock, war, &mut instance, time)
                        .await?
                    {
                        continue;
                    }
                    if !instance.progress.commanded_at_deadline
                        && war
                            .commanders_after
                            .is_some_and(|delay| time >= instance.opened.saturating_add(i64::from(delay)))
                    {
                        self.appoint_commanders(ctx, world, war, true).await?;
                    }
                }
            }
            if instance.state == WarPhase::Closing {
                let mode = if instance.progress.early_end {
                    StepMode::EarlyEnd
                } else if recovering {
                    StepMode::Recovery
                } else {
                    StepMode::Timed
                };
                self.closing(ctx, world, war, instance, time, mode).await?;
                clock.recovering.remove(&war.id);
            }
        }

        self.tick_sieges(ctx, world, clock, time).await?;
        let minute = time.div_euclid(60);
        let new_minute = clock.last_minute != Some(minute);
        let offset = self.settings.utc_offset_minutes;
        for (index, schedule) in self.settings.schedule.iter().enumerate() {
            let Some(war) = self.data.definitions.get(&schedule.war()) else {
                continue;
            };
            if new_minute {
                for warn in schedule.warnings(minute, offset) {
                    let args = [
                        warn.to_string(),
                        schedule.start_label(),
                        war.min_level.to_string(),
                        war.max_level.to_string(),
                    ];
                    self.notice(ctx, war, "upcoming", false, &args, |_| true);
                }
            }
            let Some(window) = schedule.active(time, offset) else {
                continue;
            };
            if clock.schedule_windows.get(&index) == Some(&window.start) {
                continue;
            }
            // A restart in the window must not reopen an instance which already ended in it.
            let already_started = world
                .state()
                .instance(war.id)
                .is_some_and(|row| row.opened >= window.start);
            if !already_started {
                let code = self
                    .open(
                        ctx,
                        world,
                        war,
                        clock,
                        time,
                        Some(window.end),
                        war.max_minutes,
                        OpenSiege::Registered,
                    )
                    .await?;
                if code != WkcCode::Ok {
                    tracing::info!(war = war.id, ?code, "scheduled war skipped");
                }
            }
            clock.schedule_windows.insert(index, window.start);
        }
        if new_minute {
            self.open_from_rule(ctx, world, clock, time).await?;
            clock.last_minute = Some(minute);
        }
        for war in self.data.definitions.values() {
            self.spawn_due_waves(ctx, world, war, time).await?;
        }
        Ok(())
    }

    async fn open_from_rule(
        &self,
        ctx: &Context<'_>,
        world: &World,
        clock: &mut Clock,
        time: i64,
    ) -> Result<(), Error> {
        let Ok(realm) = time::OffsetDateTime::from_unix_timestamp(
            time + i64::from(self.settings.utc_offset_minutes) * 60,
        ) else {
            return Ok(());
        };
        let realm_view = Value::record([
            ("year", Value::Int(i64::from(realm.year()))),
            ("month", Value::Int(i64::from(u8::from(realm.month())))),
            ("day", Value::Int(i64::from(realm.day()))),
            ("hour", Value::Int(i64::from(realm.hour()))),
            ("minute", Value::Int(i64::from(realm.minute()))),
        ]);
        for war in self.data.definitions.values() {
            let view = {
                let state = world.state();
                if state
                    .instance(war.id)
                    .is_some_and(|row| row.state != WarPhase::Closed)
                {
                    continue;
                }
                war_view(war.id, None, time)
            };
            if self
                .call_rule("open_war", &[view, realm_view.clone()])
                .await
                .and_then(|result| result.as_bool().or_else(|| result.field("open")?.as_bool()))
                .unwrap_or(false)
            {
                self.open(
                    ctx,
                    world,
                    war,
                    clock,
                    time,
                    None,
                    war.max_minutes,
                    OpenSiege::Registered,
                )
                .await?;
            }
        }
        Ok(())
    }

    pub(crate) async fn change_command(
        &self,
        ctx: &Context<'_>,
        op: &str,
        id: u16,
        minutes: Option<u32>,
    ) -> (bool, String) {
        let Some(world) = self.worlds.get(&ctx.world) else {
            return (false, format!("unknown world {}", ctx.world));
        };
        let Some(war) = self.data.definitions.get(&id) else {
            return (false, "not_found".into());
        };
        let mut clock = world.actor.lock().await;
        let time = self.wall_time();
        let active = world
            .state()
            .instance(id)
            .map_or(war, |row| self.active_definition(war, row));
        let result = if op == "open" {
            self.open(
                ctx,
                world,
                war,
                &mut clock,
                time,
                None,
                minutes.unwrap_or(war.max_minutes),
                OpenSiege::Registered,
            )
            .await
        } else if op == "commanders" {
            self.appoint_commanders(ctx, world, active, false).await
        } else if op == "waves" {
            self.start_waves(ctx, world, active, time).await
        } else if op == "winner" {
            let Some(nation) = minutes
                .and_then(|nation| u8::try_from(nation).ok())
                .filter(|nation| self.nations(war).contains(nation))
            else {
                return (false, "invalid".into());
            };
            self.set_winner(ctx, world, active, nation, "gm", time).await
        } else if op == "end" {
            self.end_early(ctx, world, active, time).await
        } else if op == "close" {
            if let Err(error) = async {
                self.resolve_monuments(ctx, world).await?;
                self.update_open_wars(ctx, world, time).await
            }
            .await
            {
                tracing::warn!(war = war.id, %error, "war progress could not be committed");
                return (false, "failed".into());
            }
            let instance = world
                .state()
                .instance(war.id)
                .filter(|row| row.state == WarPhase::Open)
                .cloned();
            if let Some(mut instance) = instance {
                let war = self.active_definition(war, &instance);
                self.begin_closing(ctx, world, war, &mut instance, time, false)
                    .await
                    .map(|()| WkcCode::Ok)
            } else {
                Ok(WkcCode::NotOpen)
            }
        } else {
            return (false, "invalid".into());
        };
        match result {
            Ok(WkcCode::Ok) => (true, format!("war {} {op}", war.id)),
            Ok(WkcCode::Busy) => (false, "busy".into()),
            Ok(WkcCode::Already) => (false, "already".into()),
            Ok(_) => (false, "not_open".into()),
            Err(error) => {
                tracing::warn!(war = war.id, %error, "war command was not committed");
                (false, "failed".into())
            }
        }
    }

    pub(crate) fn list(&self, simulation: &Simulation, world: WorldId) -> Result<Vec<String>, String> {
        let runtime = self
            .worlds
            .get(&world)
            .ok_or_else(|| format!("unknown world {world}"))?;
        let players = simulation
            .world_sessions(world)
            .iter()
            .filter_map(|player| Some((player.resident_zone()?, player.nation)))
            .collect::<Vec<_>>();
        let state = runtime.state();
        let mut lines = vec![format!("Wars in world {world}")];
        for war in self.data.definitions.values() {
            let instance = state.instance(war.id);
            let war = instance.map_or(war, |row| self.active_definition(war, row));
            let phase = instance.map_or(WarPhase::Closed, |row| row.state);
            let mut counts: BTreeMap<_, u32> =
                self.nations(war).into_iter().map(|nation| (nation, 0)).collect();
            if phase != WarPhase::Closed {
                for &(zone, nation) in &players {
                    if war.zones.contains(&zone) {
                        *counts.entry(nation).or_default() += 1;
                    }
                }
            }
            let winner = instance.and_then(|row| row.winner);
            let last_winner = state.wars.last_winners.get(&war.id).copied().flatten();
            lines.push(format!(
                "{} {} {:?} {phase:?} zones={:?} counts={counts:?} winner={winner:?} last_winner={last_winner:?}",
                war.id, war.name, war.kind, war.zones
            ));
        }
        Ok(lines)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "transition receives explicit UTC time and duration for replay"
    )]
    pub(super) async fn open(
        &self,
        ctx: &Context<'_>,
        world: &World,
        war: &Definition,
        clock: &mut Clock,
        time: i64,
        scheduled_end: Option<i64>,
        duration_minutes: u32,
        siege: OpenSiege,
    ) -> Result<WkcCode, Error> {
        self.advance_map_vote(ctx.storage, ctx.world, world, time).await?;
        let vote = self.voted_zone(world, war.id).and_then(|zone| {
            self.voted_definition(war.id, zone)
                .map(|definition| (zone, definition))
        });
        let war = vote.map_or(war, |(_, definition)| definition);
        if self.overlaps(&world.state(), war) {
            return Ok(WkcCode::Busy);
        }
        let duration_minutes = if war.kind == Kind::Siege && duration_minutes == 0 {
            war.max_minutes
        } else {
            duration_minutes
        };
        let max_end = (duration_minutes != 0).then(|| time + i64::from(duration_minutes) * 60);
        let end = scheduled_end.into_iter().chain(max_end).min();
        let mut instance = WarInstance {
            war: war.id,
            state: WarPhase::Open,
            opened: time,
            scheduled_end: end,
            closing_started: None,
            next_step: 0,
            winner: None,
            counts: BTreeMap::new(),
            owners: self
                .data
                .objectives
                .get(&war.id)
                .into_iter()
                .flatten()
                .filter(|(_, row)| war.zones.contains(&row.zone))
                .map(|(&index, row)| (index, row.owner))
                .collect(),
            captures: BTreeMap::new(),
            tallies: BTreeMap::new(),
            progress: Default::default(),
        };
        if let Some(castle) = self.castle_for_war(war.id) {
            instance.progress.siege_challengers = self.siege_challengers(ctx, world, castle, siege).await?;
            let owner = world.state().castles.get(&castle.id).and_then(|row| row.owner);
            if let Some((index, owner)) = castle.objective.zip(owner)
                && instance.owners.contains_key(&index)
                && let Some(clan) = ctx
                    .simulation
                    .clans(ctx.world)
                    .and_then(|clans| clans.siege_clan(owner))
            {
                instance.owners.insert(index, clan.nation);
            }
        }
        instance.progress.first_zone = vote.map(|(zone, _)| zone);
        instance.progress.scores = self.calculate_scores(world, war, &instance, time).await;
        self.persist(ctx, world, &instance, None).await?;
        for player in ctx.simulation.world_sessions(ctx.world) {
            if let Some(zone) = player.resident_zone().filter(|zone| war.zones.contains(zone)) {
                self.war_present(ctx.world, zone, player.char_id, player.nation);
            }
        }
        clock.next_count.remove(&war.id);
        clock.pending_gather.remove(&war.id);
        Self::spawns(ctx, war, true).await;
        self.refresh_siege_standings(ctx, war.id, false).await;
        self.send_home(ctx, world, |_, zone| war.clear_on_open.contains(&zone))
            .await;
        self.broadcast(ctx, self.state_message(world, war, &instance, time), |_| true);
        Self::rules_changed(ctx, war).await;
        if war.kind == Kind::Event {
            self.refresh_event_marks(ctx, world, war).await;
        }
        self.notice(ctx, war, "opened", false, &[], |_| true);
        if let Some(timer) = timer(war, &instance, time) {
            self.broadcast(ctx, timer, |player| {
                in_timer_zones(war, player.state.borrow().zone)
            });
        }
        for message in self.info_messages(war.id, Some(&instance)) {
            self.broadcast(ctx, message, |player| {
                war.zones.contains(&player.state.borrow().zone)
            });
        }
        self.opening_steps(ctx, world, clock, war, &mut instance, time)
            .await?;
        Ok(WkcCode::Ok)
    }

    async fn opening_steps(
        &self,
        ctx: &Context<'_>,
        world: &World,
        clock: &mut Clock,
        war: &Definition,
        instance: &mut WarInstance,
        time: i64,
    ) -> Result<bool, Error> {
        if war.kind != Kind::Event {
            return Ok(false);
        }
        if clock.pending_gather.contains_key(&war.id) {
            Self::gather(ctx, world, clock, war, false).await;
        }
        while let Some(step) = war.steps.get(instance.progress.opening_step) {
            let at = instance.opened.saturating_add(i64::from(step.at));
            if time < at {
                break;
            }
            match step.action {
                Action::End => {
                    self.end_early(ctx, world, war, time).await?;
                    return Ok(true);
                }
                Action::Waves => {
                    let start = war.waves_due(instance.opened).map_or(at, |due| due.min(at));
                    self.start_waves(ctx, world, war, start).await?;
                }
                Action::Gather => Self::gather(ctx, world, clock, war, true).await,
                _ => {
                    self.run_step(ctx, world, war, instance, step, time, StepMode::Timed)
                        .await?
                }
            }
            *instance = self
                .checkpoint_opening(ctx, world, war.id, |current| {
                    current.progress.opening_step += 1;
                    match step.action {
                        Action::Decide => {
                            current.winner = instance.winner;
                            current
                                .progress
                                .decided_by
                                .clone_from(&instance.progress.decided_by);
                            current.progress.scores.clone_from(&instance.progress.scores);
                        }
                        Action::Rewards => {
                            current.progress.reward_snapshot = None;
                            current.progress.reward_cursor = 0;
                        }
                        Action::Demote => current.progress.commanders.clear(),
                        _ => {}
                    }
                })
                .await?;
        }
        Ok(false)
    }

    pub(super) async fn checkpoint_opening(
        &self,
        ctx: &Context<'_>,
        world: &World,
        war: u16,
        update: impl Fn(&mut WarInstance),
    ) -> Result<WarInstance, Error> {
        let mut snapshot = world
            .state()
            .active(war)
            .cloned()
            .ok_or(Error::OpeningInstance(war))?;
        update(&mut snapshot);
        self.write_instance(ctx, &snapshot, None).await?;
        // Publish only the fields owned by the step. Zone actors can record kills during the write.
        let mut state = world.state();
        let current = state.active(war).ok_or(Error::OpeningInstance(war))?;
        update(current);
        Ok(current.clone())
    }

    async fn end_early(
        &self,
        ctx: &Context<'_>,
        world: &World,
        war: &Definition,
        time: i64,
    ) -> Result<WkcCode, Error> {
        let Some(mut instance) = world
            .state()
            .instance(war.id)
            .filter(|row| row.state != WarPhase::Closed)
            .cloned()
        else {
            return Ok(WkcCode::NotOpen);
        };
        if instance.state == WarPhase::Open {
            self.begin_closing_with_mode(ctx, world, war, &mut instance, time, StepMode::EarlyEnd)
                .await?;
        } else if !instance.progress.early_end {
            instance.progress.early_end = true;
            self.persist(ctx, world, &instance, None).await?;
        }
        self.closing(ctx, world, war, instance, time, StepMode::EarlyEnd)
            .await?;
        Ok(WkcCode::Ok)
    }

    fn overlaps(&self, state: &State, war: &Definition) -> bool {
        state.wars.instances.iter().any(|row| {
            row.state != WarPhase::Closed
                && self.data.definitions.get(&row.war).is_some_and(|other| {
                    self.active_definition(other, row)
                        .zones
                        .iter()
                        .any(|zone| war.zones.contains(zone))
                })
        })
    }

    async fn begin_closing(
        &self,
        ctx: &Context<'_>,
        world: &World,
        war: &Definition,
        instance: &mut WarInstance,
        time: i64,
        silent: bool,
    ) -> Result<(), Error> {
        let mode = if silent {
            StepMode::Recovery
        } else {
            StepMode::Timed
        };
        self.begin_closing_with_mode(ctx, world, war, instance, time, mode)
            .await
    }

    async fn begin_closing_with_mode(
        &self,
        ctx: &Context<'_>,
        world: &World,
        war: &Definition,
        instance: &mut WarInstance,
        time: i64,
        mode: StepMode,
    ) -> Result<(), Error> {
        self.commander_deaths(ctx, world).await?;
        self.accrue_time(world, war.id, self.instant(), true);
        {
            let mut state = world.state();
            state.sealed.insert(war.id);
            if let Some(latest) = state.instance(war.id) {
                *instance = latest.clone();
            }
        }
        instance.state = WarPhase::Closing;
        instance.progress.early_end = mode == StepMode::EarlyEnd;
        instance.closing_started = Some(time);
        let persisted = self.persist(ctx, world, instance, None).await;
        world.state().sealed.remove(&war.id);
        persisted?;
        world.state().present.remove(&war.id);
        self.refresh_siege_standings(ctx, war.id, true).await;
        self.clear_event_marks(ctx, world, war);
        Self::rules_changed(ctx, war).await;
        if mode != StepMode::Recovery {
            self.broadcast(ctx, self.state_message(world, war, instance, time), |_| true);
            if let Some(timer) = clear_timer(war) {
                self.broadcast(ctx, timer, |player| {
                    in_timer_zones(war, player.state.borrow().zone)
                });
            }
        }
        Ok(())
    }

    async fn closing(
        &self,
        ctx: &Context<'_>,
        world: &World,
        war: &Definition,
        mut instance: WarInstance,
        time: i64,
        mode: StepMode,
    ) -> Result<(), Error> {
        while let Some(step) = war.closing.get(usize::from(instance.next_step)) {
            let started = instance.closing_started.unwrap_or(time);
            if mode == StepMode::Timed && time.saturating_sub(started) < i64::from(step.at) {
                break;
            }
            if step.action != Action::End {
                self.run_step(ctx, world, war, &mut instance, step, time, mode)
                    .await?;
            }
            instance.next_step += 1;
            if step.action == Action::End {
                break;
            }
            if usize::from(instance.next_step) < war.closing.len() {
                self.persist(ctx, world, &instance, None).await?;
            }
        }
        let ended = usize::from(instance.next_step) >= war.closing.len()
            || instance
                .next_step
                .checked_sub(1)
                .and_then(|index| war.closing.get(usize::from(index)))
                .is_some_and(|step| step.action == Action::End);
        if ended {
            self.demote_commanders(ctx, &mut instance).await?;
            self.despawn_waves(ctx, world, &mut instance).await?;
            Self::spawns(ctx, war, false).await;
            instance.state = WarPhase::Closed;
            let result = self.result(&instance, time);
            self.persist(ctx, world, &instance, Some(result)).await?;
            if let Err(error) = self.refresh_war_board(ctx, world).await {
                tracing::warn!(war = war.id, %error, "war board refresh will be retried");
            }
            Self::rules_changed(ctx, war).await;
            self.broadcast(ctx, self.state_message(world, war, &instance, time), |_| true);
        }
        Ok(())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "steps run against an explicit instance and schedule mode"
    )]
    async fn run_step(
        &self,
        ctx: &Context<'_>,
        world: &World,
        war: &Definition,
        instance: &mut WarInstance,
        step: &Step,
        time: i64,
        mode: StepMode,
    ) -> Result<(), Error> {
        match step.action {
            Action::Decide if war.kind == Kind::Siege => {
                if let Some((castle, holder)) =
                    self.castle_for_war(war.id).zip(instance.progress.siege_holder)
                    && ctx
                        .simulation
                        .clans(ctx.world)
                        .is_some_and(|clans| clans.siege_clan(holder).is_some())
                {
                    self.set_castle_owner(ctx, world, castle, holder).await?;
                }
            }
            Action::Decide if mode != StepMode::Recovery && instance.winner.is_none() => {
                instance.progress.scores = self.calculate_scores(world, war, instance, time).await;
                let last = world.state().wars.last_winners.get(&war.id).copied().flatten();
                if let Some((winner, kind)) =
                    self.decide(war, instance, super::victory::Trigger::Decide(last))
                {
                    instance.winner = Some(winner);
                    instance.progress.decided_by = Some(kind.key().into());
                }
            }
            Action::Announce if mode == StepMode::Timed => {
                if let Some(text) = &step.text {
                    self.notice(ctx, war, text, true, &[], |_| true);
                }
            }
            Action::AnnounceZone if mode == StepMode::Timed => {
                if let Some(text) = &step.text {
                    self.send_notice(ctx, war, text, &self.data.notice_kind, &[], |player| {
                        player
                            .resident_zone()
                            .is_some_and(|zone| war.zones.contains(&zone))
                    });
                }
            }
            Action::Rewards => {
                self.rewards(ctx, world, war, instance, time).await?;
            }
            Action::AnnounceResult if mode == StepMode::Timed => self.announce_result(ctx, war, instance),
            Action::Banish => {
                self.send_home(ctx, world, |nation, zone| {
                    self.banish_from(ctx.world, war, nation, zone)
                })
                .await
            }
            Action::Demote => self.demote_commanders(ctx, instance).await?,
            Action::Despawn => {
                self.despawn_waves(ctx, world, instance).await?;
                Self::spawns(ctx, war, false).await;
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) async fn persist(
        &self,
        ctx: &Context<'_>,
        world: &World,
        instance: &WarInstance,
        result: Option<WarResult>,
    ) -> Result<(), Error> {
        let ended = result.is_some();
        self.write_instance(ctx, instance, result).await?;
        let mut state = world.state();
        if ended {
            state.board_dirty = self.data.board.has_history();
            state.joined.remove(&instance.war);
            state.head_counts.remove(&instance.war);
            state.pairs.remove(&instance.war);
            state.decisions.remove(&instance.war);
            state.dirty.remove(&instance.war);
            state.wave_removals.remove(&instance.war);
            state.wave_zones.remove(&instance.war);
            state.wars.last_winners.insert(instance.war, instance.winner);
            // SES-011 (Q-2066): the war just ended is the realm's latest; without a winner it gives 0.
            state.wars.realm_last_winner = Some(instance.winner.unwrap_or(0));
        }
        state.set_instance(instance.clone());
        Ok(())
    }

    pub(super) async fn write_instance(
        &self,
        ctx: &Context<'_>,
        instance: &WarInstance,
        result: Option<WarResult>,
    ) -> Result<(), Error> {
        ctx.storage
            .commit_war(WarCommit {
                world: ctx.world,
                instance: instance.clone(),
                result,
                results_kept: self.data.results_kept,
                payout: None,
            })?
            .await?;
        Ok(())
    }

    fn result(&self, instance: &WarInstance, closed: i64) -> WarResult {
        let mut top_three = BTreeMap::<_, Vec<_>>::new();
        let mut tallies: Vec<_> = instance.tallies.iter().collect();
        tallies.sort_by_key(|(id, tally)| (std::cmp::Reverse(tally.kills), **id));
        for (&id, tally) in tallies {
            let top = top_three.entry(tally.nation).or_default();
            if top.len() < 3 {
                top.push(id);
            }
        }
        WarResult {
            closed,
            cleared: instance.progress.cleared,
            scores: self.scores(Some(instance)),
            top_three,
        }
    }

    fn scores(&self, instance: Option<&WarInstance>) -> BTreeMap<u8, i32> {
        instance.map_or_else(BTreeMap::new, |row| {
            if row.progress.scores.is_empty() {
                self.base_scores(row)
            } else {
                row.progress.scores.clone()
            }
        })
    }

    /// SES-011 (Q-2066): the realm's last war winner for `CharacterList`: the winner of the world's most
    /// recently finished war as stored and kept up to date when a war ends, 0 when that war had none, and
    /// `war.start_last_winner` while the world has no war result.
    pub(crate) fn realm_last_winner(&self, world: WorldId) -> u8 {
        self.worlds
            .get(&world)
            .and_then(|world| world.state().wars.realm_last_winner)
            .unwrap_or(self.data.start_last_winner)
    }

    pub(crate) fn info(&self, world: WorldId, reader: cs_storage::CharId, war: u16) -> [ServerMessage; 2] {
        let mut state = self.worlds.get(&world).map(World::state);
        if self.data.definitions.contains_key(&war)
            && let Some(state) = state.as_mut()
        {
            state.info_readers.insert((war, reader), self.instant());
        }
        let instance = state.as_ref().and_then(|state| state.instance(war));
        // Q-1926 (REF-020A): a replay's war state answers, whether or not the war is open.
        #[cfg(feature = "test-hooks")]
        if let Some(replay) = state.as_ref().and_then(|state| state.replay_war(war)) {
            let (owners, scores) = replay.answer(instance, self.scores(instance));
            return [
                ServerMessage::WarObjectives(proto::WarObjectives {
                    war,
                    owners: owners
                        .into_iter()
                        .map(|(index, owner)| proto::ObjectiveOwner { index, owner })
                        .collect(),
                }),
                score_message(war, scores),
            ];
        }
        self.info_messages(war, instance)
    }

    fn info_messages(&self, war: u16, instance: Option<&WarInstance>) -> [ServerMessage; 2] {
        [
            objectives(war, instance),
            score_message(war, self.scores(instance)),
        ]
    }

    pub(crate) fn event_join(
        &self,
        world: WorldId,
        player: &ZoneSession,
        request: proto::EventJoin,
    ) -> ServerMessage {
        let state = player.state.borrow();
        let (level, alive) = (state.level, state.hp != 0);
        drop(state);
        let (code, joined) = self.join(
            world,
            request.war,
            player.char_id,
            player.nation,
            level,
            alive,
            request.join,
        );
        ServerMessage::EventJoinResult(proto::EventJoinResult {
            war: request.war,
            joined,
            code,
        })
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "inputs are the request and a character snapshot"
    )]
    pub(super) fn join(
        &self,
        world: WorldId,
        id: u16,
        player: cs_storage::CharId,
        nation: u8,
        level: u16,
        alive: bool,
        join: bool,
    ) -> (WkcCode, bool) {
        let Some(world) = self.worlds.get(&world) else {
            return (WkcCode::NotFound, false);
        };
        let mut state = world.state();
        if join && !alive {
            let present = state
                .joined
                .get(&id)
                .is_some_and(|joined| joined.contains(&player));
            return (WkcCode::Dead, present);
        }
        let Some(war) = self.data.definitions.get(&id) else {
            return (WkcCode::NotFound, false);
        };
        if war.kind != Kind::Event || !war.joinable {
            return (WkcCode::NotAllowed, false);
        }
        if !state.instance(id).is_some_and(|row| row.state == WarPhase::Open) {
            return (WkcCode::NotOpen, false);
        }
        let joined = state.joined.entry(id).or_default();
        if !join {
            joined.remove(&player);
            return (WkcCode::Ok, false);
        }
        let present = joined.contains(&player);
        if let Err(code) = war.eligibility(nation, level) {
            return (code, present);
        }
        if present {
            return (WkcCode::Already, true);
        }
        let nations = if war.nations.is_empty() {
            self.data.nations.len().max(1)
        } else {
            war.nations.len()
        };
        if war.cap != 0 && joined.len() >= usize::from(war.cap) * nations {
            return (WkcCode::Full, false);
        }
        joined.insert(player);
        (WkcCode::Ok, true)
    }

    pub(crate) fn on_arrival(
        &self,
        world: WorldId,
        zone: ZoneId,
        send: impl Fn(ServerMessage) -> bool,
    ) -> bool {
        let Some(world) = self.worlds.get(&world) else {
            return true;
        };
        let state = world.state();
        for instance in &state.wars.instances {
            if instance.state != WarPhase::Open {
                continue;
            }
            let Some(war) = self.data.definitions.get(&instance.war) else {
                continue;
            };
            let war = self.active_definition(war, instance);
            if war.zones.contains(&zone) && !self.info_messages(war.id, Some(instance)).into_iter().all(&send)
            {
                return false;
            }
            if war.zones.contains(&zone)
                && let Some(marks) = state.event_marks.get(&war.id)
                && !send(ServerMessage::EventMarks(marks.clone()))
            {
                return false;
            }
            if in_timer_zones(war, zone)
                && let Some(timer) = timer(war, instance, self.wall_time())
                && !send(timer)
            {
                return false;
            }
        }
        true
    }

    pub(crate) fn on_zone_departure(
        &self,
        world: WorldId,
        from: ZoneId,
        to: ZoneId,
        send: impl Fn(ServerMessage) -> bool,
    ) -> bool {
        let Some(world) = self.worlds.get(&world) else {
            return true;
        };
        let state = world.state();
        state.wars.instances.iter().all(|instance| {
            if instance.state != WarPhase::Open {
                return true;
            }
            self.data.definitions.get(&instance.war).is_none_or(|war| {
                let war = self.active_definition(war, instance);
                let leaving_marks = state.event_marks.contains_key(&war.id)
                    && war.zones.contains(&from)
                    && !war.zones.contains(&to);
                (!leaving_marks || send(super::events::empty_marks(war.id)))
                    && (instance.scheduled_end.is_none()
                        || !in_timer_zones(war, from)
                        || in_timer_zones(war, to)
                        || clear_timer(war).is_none_or(&send))
            })
        })
    }

    pub(crate) fn send_entry_notices(&self, send: impl Fn(ServerMessage) -> bool) -> bool {
        self.notices.send(&send)
    }

    pub(crate) fn server_clock(&self) -> ServerMessage {
        self.server_clock_at(self.wall_time())
    }

    fn server_clock_at(&self, time: i64) -> ServerMessage {
        ServerMessage::ServerClock(proto::ServerClock {
            utc: time.try_into().unwrap_or_default(),
            offset_minutes: self.settings.utc_offset_minutes,
        })
    }

    pub(crate) fn on_enter_world(&self, world: WorldId, send: impl Fn(ServerMessage) -> bool) -> bool {
        let Some(world) = self.worlds.get(&world) else {
            return true;
        };
        let state = world.state();
        let time = self.wall_time();
        state.wars.instances.iter().all(|instance| {
            if instance.state == WarPhase::Closed
                && state
                    .wars
                    .last_winners
                    .get(&instance.war)
                    .copied()
                    .flatten()
                    .is_none()
            {
                return true;
            }
            self.data.definitions.get(&instance.war).is_none_or(|war| {
                send(state_message(
                    &state,
                    self.active_definition(war, instance),
                    instance,
                    time,
                ))
            })
        })
    }

    /// WAR-012, WAR-013: whether `war`'s head count is due, on the war's own clock; when it is,
    /// the next one is due `count_interval` later.
    pub(super) fn count_due(&self, clock: &mut Clock, war: &Definition) -> bool {
        let current = self.instant();
        let due = clock.next_count.entry(war.id).or_insert(current);
        if current < *due {
            return false;
        }
        *due = current + war.interval();
        true
    }

    fn count_if_due(&self, ctx: &Context<'_>, world: &World, clock: &mut Clock, war: &Definition) {
        if !self.count_due(clock, war) {
            return;
        }
        let counts = self.collect_counts(ctx, war);
        world.state().head_counts.insert(war.id, counts.clone());
        if war.show_counts {
            for message in count_messages(war.id, counts) {
                self.broadcast(ctx, message, |player| {
                    player
                        .resident_zone()
                        .is_some_and(|zone| war.zones.contains(&zone))
                });
            }
        }
    }

    pub(crate) fn live_counts(
        &self,
        ctx: &Context<'_>,
        id: u16,
    ) -> Result<impl Iterator<Item = ServerMessage> + use<>, &'static str> {
        let world = self.worlds.get(&ctx.world).ok_or("not_found")?;
        let war = self.data.definitions.get(&id).ok_or("not_found")?;
        let state = world.state();
        let row = state
            .instance(id)
            .filter(|row| row.state != WarPhase::Closed)
            .ok_or("not_open")?;
        let war = self.active_definition(war, row);
        drop(state);
        Ok(count_messages(id, self.collect_counts(ctx, war)))
    }

    fn collect_counts(&self, ctx: &Context<'_>, war: &Definition) -> BTreeMap<ZoneId, BTreeMap<u8, u16>> {
        let nations = self.nations(war);
        let mut counts: BTreeMap<ZoneId, BTreeMap<u8, u16>> = war
            .zones
            .iter()
            .map(|&zone| (zone, nations.iter().map(|&nation| (nation, 0)).collect()))
            .collect();
        for player in ctx.simulation.world_sessions(ctx.world) {
            if let Some(zone) = player.resident_zone()
                && let Some(counts) = counts.get_mut(&zone)
            {
                let count = counts.entry(player.nation).or_default();
                *count = count.saturating_add(1);
            }
        }
        counts
    }

    async fn rules_changed(ctx: &Context<'_>, war: &Definition) {
        for &zone in &war.zones {
            ctx.simulation.rules_changed(zone).await;
        }
    }

    async fn spawns(ctx: &Context<'_>, def: &Definition, spawn: bool) {
        let war = def.id;
        for (&id, map) in ctx.maps {
            if (def.zones.contains(&id)
                || !spawn && map.server.data.spawns.iter().any(|row| row.war == Some(war)))
                && let Some(zone) = ctx.simulation.zone(ctx.world, id)
                && let Err(error) = zone.war_spawns(war, spawn).await
            {
                tracing::warn!(war, zone = id, %error, "war spawn update did not complete");
            }
        }
    }

    async fn send_home(&self, ctx: &Context<'_>, world: &World, matches: impl Fn(u8, ZoneId) -> bool) {
        let mut players = ctx.simulation.world_sessions(ctx.world);
        if world.placement_rng.is_some() {
            players.sort_unstable_by_key(|player| player.char_id);
        }
        let placements = players
            .into_iter()
            .filter_map(|player| {
                let zone = player.state.borrow().zone;
                matches(player.nation, zone).then(|| {
                    (
                        player.char_id,
                        self.home(ctx.world, player.nation, zone, ctx.maps),
                    )
                })
            })
            .filter_map(|(id, home)| home.map(|home| (id, home)))
            .collect::<Vec<_>>();
        world.state().pending_home.extend(placements);
        Self::send_pending_home(ctx, world).await;
    }

    async fn send_pending_home(ctx: &Context<'_>, world: &World) {
        let mut pending = std::mem::take(&mut world.state().pending_home);
        if pending.is_empty() {
            return;
        }
        for player in ctx.simulation.world_sessions(ctx.world) {
            let Some(home) = pending.remove(&player.char_id) else {
                continue;
            };
            if player.summon_after_loading(home) {
                continue;
            }
            if let Some(zone) = player
                .resident_key()
                .and_then(|zone| ctx.simulation.zone_at(ctx.world, zone))
                && let Err(error) = zone
                    .place(player.char_id, home.zone, home.position, home.heading)
                    .await
            {
                if matches!(error, crate::zone::ZoneError::InventoryBusy) {
                    world.state().pending_home.insert(player.char_id, home);
                } else if !player.summon_after_loading(home) {
                    tracing::warn!(character = %player.char_id, %error, "war could not send character home");
                }
            }
        }
    }

    pub(super) async fn update_open_wars(
        &self,
        ctx: &Context<'_>,
        world: &World,
        time: i64,
    ) -> Result<(), Error> {
        let inspect_scores = if let Some(rules) = &self.rules {
            rules.lock().await.is_scripted("war_score")
        } else {
            false
        };
        let now = self.instant();
        for war in self.data.definitions.values() {
            let snapshot = {
                let mut state = world.state();
                state
                    .info_readers
                    .retain(|_, seen| now.saturating_duration_since(*seen) < Duration::from_secs(60));
                let dirty = state.dirty.remove(&war.id);
                let candidate = state.decisions.get(&war.id).copied();
                let changes = state.objective_changes.remove(&war.id).unwrap_or_default();
                state
                    .instance(war.id)
                    .filter(|row| row.state == WarPhase::Open)
                    .cloned()
                    .map(|row| (row, dirty, candidate, changes))
            };
            let Some((mut row, dirty, candidate, changes)) = snapshot else {
                continue;
            };
            let war = self.active_definition(war, &row);
            if dirty || inspect_scores {
                let scores = self.calculate_scores(world, war, &row, time).await;
                let score_changed = scores != row.progress.scores;
                row.progress.scores = scores;
                if dirty || score_changed {
                    // Changes later than the snapshot remain dirty and go in the next commit.
                    if let Err(error) = self.write_instance(ctx, &row, None).await {
                        let mut state = world.state();
                        state.dirty.insert(war.id);
                        let later = state.objective_changes.remove(&war.id).unwrap_or_default();
                        state
                            .objective_changes
                            .insert(war.id, changes.into_iter().chain(later).collect());
                        return Err(error);
                    }
                    if let Some(current) = world.state().active(war.id) {
                        current.progress.scores.clone_from(&row.progress.scores);
                    }
                    for change in changes {
                        self.announce_objective(ctx, war, change).await;
                    }
                    if score_changed {
                        self.publish_score(ctx, world, war, &row);
                    }
                }
            }
            if let Some((nation, kind)) = candidate {
                self.set_winner(ctx, world, war, nation, kind.key(), time).await?;
                world.state().decisions.remove(&war.id);
            }
        }
        Ok(())
    }

    pub(super) fn publish_score(
        &self,
        ctx: &Context<'_>,
        world: &World,
        war: &Definition,
        row: &WarInstance,
    ) {
        let eligible: std::collections::BTreeSet<_> = world
            .state()
            .info_readers
            .keys()
            .filter_map(|&(id, char)| (id == war.id).then_some(char))
            .collect();
        let [_, score] = self.info_messages(war.id, Some(row));
        self.broadcast(ctx, score, |player| {
            eligible.contains(&player.char_id)
                || player
                    .resident_zone()
                    .is_some_and(|zone| war.zones.contains(&zone))
        });
    }

    async fn announce_objective(
        &self,
        ctx: &Context<'_>,
        war: &Definition,
        change: super::objectives::Change,
    ) {
        if let Some((zone, link)) = change.closed_flag
            && let Some(handle) = ctx.simulation.zone(ctx.world, zone)
            && let Err(error) = handle.war_flag_closed(link).await
        {
            tracing::warn!(war = war.id, zone, link, %error, "flag closed after zone stopped");
        }
        let in_zone = |player: &ZoneSession| {
            player
                .resident_zone()
                .is_some_and(|zone| war.zones.contains(&zone))
        };
        let objective = string_id_arg(&change.name);
        if let Some(index) = change.index {
            self.broadcast(
                ctx,
                ServerMessage::WarObjectiveChange(proto::WarObjectiveChange {
                    war: war.id,
                    index,
                    owner: change.owner,
                }),
                in_zone,
            );
            for (key, own) in [("objective_own", true), ("objective_other", false)] {
                let (text, kind) = match war.notices.get(key) {
                    Some(Notice::Text(text)) => (text, &self.data.objective_kind),
                    Some(Notice::WithKind { text, kind }) => (text, kind),
                    None => continue,
                };
                self.send_notice(ctx, war, text, kind, std::slice::from_ref(&objective), |player| {
                    in_zone(player) && (player.nation == change.owner) == own
                });
            }
        }
        if change.siege_monument {
            self.refresh_siege_standings(ctx, war.id, false).await;
        }
        let nation = self.nation_arg(change.nation);
        if let Some(text) = &change.notice {
            let mut actor = change.actor;
            if let Some(id) = change.offline_actor
                && let Ok(reply) = ctx.storage.load_character(id)
                && let Ok(Some(character)) = reply.await
                && character.world == ctx.world
            {
                actor = character.name;
            }
            let args = [
                plain_arg(change.clan.as_deref().unwrap_or_default()),
                plain_arg(&actor),
                nation.clone(),
                objective.clone(),
            ];
            for kind in &self.data.objective_notice_kinds {
                self.send_notice(ctx, war, text, kind, &args, |_| true);
            }
        }
        if let Some(count) = change.captures {
            let mut args = vec![nation, objective, count.to_string()];
            if change.siege_monument
                && let Some(clan) = change.clan
            {
                args.push(plain_arg(&clan));
            }
            self.notice(ctx, war, "capture", false, &args, |_| true);
        }
    }

    pub(super) fn nation_arg(&self, nation: u8) -> String {
        self.data
            .nations
            .get(&nation)
            .map_or_else(|| nation.to_string(), |name| string_id_arg(name))
    }

    async fn set_winner(
        &self,
        ctx: &Context<'_>,
        world: &World,
        war: &Definition,
        nation: u8,
        kind: &str,
        time: i64,
    ) -> Result<WkcCode, Error> {
        let snapshot = world.state().active(war.id).cloned();
        let Some(mut row) = snapshot else {
            return Ok(WkcCode::NotOpen);
        };
        if row.winner.is_some() || row.progress.cleared {
            return Ok(WkcCode::Already);
        }
        row.winner = Some(nation);
        row.progress.decided_by = Some(kind.to_owned());
        self.write_instance(ctx, &row, None).await?;
        // Kills can arrive during the write. Publish only the newly acknowledged fields.
        if let Some(current) = world.state().active(war.id) {
            current.winner = row.winner;
            current.progress.decided_by.clone_from(&row.progress.decided_by);
        }
        self.broadcast(ctx, self.state_message(world, war, &row, time), |_| true);
        let count = row.counts.get(&nation).copied().unwrap_or_default();
        self.notice(
            ctx,
            war,
            "victory",
            false,
            &[
                self.nation_arg(nation),
                count.kills.to_string(),
                count.dead.to_string(),
            ],
            |_| true,
        );
        if war.close_on_victory {
            self.begin_closing(ctx, world, war, &mut row, time, false).await?;
        }
        Ok(WkcCode::Ok)
    }

    fn announce_result(&self, ctx: &Context<'_>, war: &Definition, instance: &WarInstance) {
        let Some(winner) = instance.winner else {
            self.notice(ctx, war, "no_winner", false, &[], |_| true);
            return;
        };
        let nations = self.nations(war);
        for &nation in &nations {
            let won = nation == winner;
            let other = if won {
                nations.iter().copied().find(|&n| n != winner)
            } else {
                Some(winner)
            };
            let count = instance.counts.get(&nation).copied().unwrap_or_default();
            let args = [
                self.nation_arg(nation),
                other.map(|id| self.nation_arg(id)).unwrap_or_default(),
                count.kills.to_string(),
                count.dead.to_string(),
            ];
            self.notice(
                ctx,
                war,
                if won { "won" } else { "lost" },
                false,
                &args,
                |player| player.nation == nation,
            );
        }
    }

    pub(super) fn notice(
        &self,
        ctx: &Context<'_>,
        war: &Definition,
        name: &str,
        literal_id: bool,
        args: &[String],
        audience: impl Fn(&ZoneSession) -> bool,
    ) {
        let (text, kind) = match war.notices.get(name) {
            Some(Notice::WithKind { text, kind }) => (text.as_str(), kind.as_str()),
            Some(Notice::Text(text)) => (text.as_str(), self.data.notice_kind.as_str()),
            None if literal_id => (name, self.data.notice_kind.as_str()),
            None => return,
        };
        self.send_notice(ctx, war, text, kind, args, audience);
    }

    pub(super) fn send_notice(
        &self,
        ctx: &Context<'_>,
        war: &Definition,
        text: &str,
        kind: &str,
        args: &[String],
        audience: impl Fn(&ZoneSession) -> bool,
    ) {
        if let Some(notice) = super::notices::announcement(&war.name, text, kind, args) {
            self.broadcast(ctx, ServerMessage::Notice(notice), audience);
        }
    }

    pub(super) fn broadcast(
        &self,
        ctx: &Context<'_>,
        message: ServerMessage,
        audience: impl Fn(&ZoneSession) -> bool,
    ) {
        for player in ctx
            .simulation
            .world_sessions(ctx.world)
            .iter()
            .filter(|player| audience(player))
        {
            player.send_war(message.clone());
        }
    }

    fn state_message(&self, world: &World, war: &Definition, row: &WarInstance, time: i64) -> ServerMessage {
        state_message(&world.state(), war, row, time)
    }
}

fn count_messages(
    war: u16,
    counts: BTreeMap<ZoneId, BTreeMap<u8, u16>>,
) -> impl Iterator<Item = ServerMessage> {
    counts.into_iter().map(move |(zone, counts)| {
        ServerMessage::WarCounts(proto::WarCounts {
            war,
            zone,
            counts: counts
                .into_iter()
                .take(8)
                .map(|(nation, players)| proto::NationCount { nation, players })
                .collect(),
        })
    })
}

fn must_finish(row: &WarInstance, time: i64) -> bool {
    row.state == WarPhase::Closing
        || (row.state == WarPhase::Open && row.scheduled_end.is_some_and(|end| end <= time))
}

fn remaining(end: i64, time: i64) -> u32 {
    end.saturating_sub(time).clamp(0, 604_800) as u32
}

fn wire_phase(state: WarPhase) -> proto::WarPhase {
    match state {
        WarPhase::Closed => proto::WarPhase::Closed,
        WarPhase::Open => proto::WarPhase::Open,
        WarPhase::Closing => proto::WarPhase::Closing,
    }
}

fn state_message(state: &State, war: &Definition, row: &WarInstance, time: i64) -> ServerMessage {
    ServerMessage::WarState(proto::WarState {
        war: war.id,
        state: wire_phase(row.state),
        zones: war.zones.clone(),
        seconds: match row.state {
            WarPhase::Closed => None,
            WarPhase::Open => row.scheduled_end.map(|end| remaining(end, time)),
            WarPhase::Closing => row
                .closing_started
                .zip(war.closing.last())
                .map(|(start, step)| remaining(start.saturating_add(i64::from(step.at)), time)),
        },
        winner: row.winner,
        last_winner: state.wars.last_winners.get(&war.id).copied().flatten(),
    })
}

fn in_timer_zones(war: &Definition, zone: ZoneId) -> bool {
    war.timer.as_ref().is_some_and(|timer| {
        if timer.zones.is_empty() {
            war.zones.contains(&zone)
        } else {
            timer.zones.contains(&zone)
        }
    })
}

fn timer(war: &Definition, row: &WarInstance, time: i64) -> Option<ServerMessage> {
    let timer = war.timer.as_ref()?;
    Some(ServerMessage::Timer(proto::Timer {
        slot: timer.slot,
        kind: timer.kind,
        seconds: Some(remaining(row.scheduled_end?, time)),
        value: None,
    }))
}

fn clear_timer(war: &Definition) -> Option<ServerMessage> {
    Some(ServerMessage::Timer(proto::Timer {
        slot: war.timer.as_ref()?.slot,
        kind: 0,
        seconds: None,
        value: None,
    }))
}

fn score_message(war: u16, scores: BTreeMap<u8, i32>) -> ServerMessage {
    ServerMessage::WarScore(proto::WarScore {
        war,
        scores: scores
            .into_iter()
            .take(8)
            .map(|(nation, score)| proto::NationScore { nation, score })
            .collect(),
    })
}

fn objectives(war: u16, row: Option<&WarInstance>) -> ServerMessage {
    ServerMessage::WarObjectives(proto::WarObjectives {
        war,
        owners: row
            .into_iter()
            .flat_map(|row| &row.owners)
            .map(|(&index, &owner)| proto::ObjectiveOwner { index, owner })
            .collect(),
    })
}

pub(super) fn war_view(id: u16, row: Option<&WarInstance>, time: i64) -> Value {
    let state = match row.map(|row| row.state) {
        None | Some(WarPhase::Closed) => "closed",
        Some(WarPhase::Open) => "open",
        Some(WarPhase::Closing) => "closing",
    };
    Value::View(View::new([
        ("id", Value::Int(i64::from(id))),
        ("state", Value::enum_name(state)),
        (
            "seconds_open",
            Value::Int(row.map_or(0, |row| {
                time.saturating_sub(row.opened).clamp(0, i64::from(u32::MAX))
            })),
        ),
        (
            "winner",
            row.and_then(|row| row.winner)
                .map_or(Value::Nil, |winner| Value::Int(i64::from(winner))),
        ),
    ]))
}

#[cfg(test)]
mod tests {
    use cs_storage::{CharId, WarTally};

    use super::*;

    /// WAR-015: a stored result keeps the top three characters of each nation by kills, the older
    /// id first on equal kills.
    #[test]
    fn war_015_a_result_keeps_the_top_three_of_each_nation_by_kills() {
        let wars = Wars::with_worlds(
            super::super::data::Data::default(),
            super::super::Settings::default(),
            [1],
        );
        let tally = |nation, kills| WarTally {
            nation,
            kills,
            ..WarTally::default()
        };
        let instance = WarInstance {
            war: 7,
            state: WarPhase::Closed,
            opened: 0,
            scheduled_end: None,
            closing_started: None,
            next_step: 0,
            winner: None,
            counts: BTreeMap::new(),
            owners: BTreeMap::new(),
            captures: BTreeMap::new(),
            tallies: BTreeMap::from([
                (CharId(1), tally(1, 2)),
                (CharId(2), tally(1, 9)),
                (CharId(3), tally(1, 5)),
                (CharId(4), tally(1, 5)),
                (CharId(5), tally(2, 1)),
            ]),
            progress: Default::default(),
        };
        let result = wars.result(&instance, 60);
        assert_eq!(result.closed, 60);
        assert_eq!(
            result.top_three,
            BTreeMap::from([(1, vec![CharId(2), CharId(3), CharId(4)]), (2, vec![CharId(5)])])
        );
    }
}
