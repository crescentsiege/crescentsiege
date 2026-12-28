//! Realm-time elections and impeachment ballots (WAR-091, WAR-092).

use cs_proto::{
    ClanTag, ElectionNominee, ElectionOp, ElectionPhase, ElectionReply, ElectionRequest, ImpeachPhase,
    ImpeachReply, ImpeachReplyOp, ImpeachRequest, ImpeachRequestOp, ServerMessage, WkcCode,
};
use cs_script::Value;
use cs_storage::{
    CharId, Character, StorageHandle, WorldId,
    rulers::{Change, Election, Impeachment, NationRows, Nominee},
};
use time::{OffsetDateTime, Time};

use crate::zone::Simulation;

use super::{
    Context, Error, Wars, World,
    rulers::{failed, payout},
};

const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Repeat {
    Month,
    Weeks(i64),
}

/// The realm-time recurrence of ruler elections (WAR-091).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElectionSchedule {
    repeat: Repeat,
    day: u8,
    seconds: i64,
}

impl ElectionSchedule {
    /// Builds a validated monthly or every-N-weeks schedule.
    pub fn new(every: &str, day: u8, time: &str) -> Result<Self, &'static str> {
        let repeat = if every == "month" && (1..=28).contains(&day) {
            Repeat::Month
        } else if let Some(weeks) = every
            .strip_prefix("weeks:")
            .and_then(|value| value.parse().ok())
            .filter(|weeks| (1..=52).contains(weeks) && day <= 6)
        {
            Repeat::Weeks(weeks)
        } else {
            return Err("invalid war.election recurrence or day");
        };
        let time = time
            .split_once(':')
            .filter(|(h, m)| h.len() == 2 && m.len() == 2)
            .and_then(|(h, m)| Time::from_hms(h.parse().ok()?, m.parse().ok()?, 0).ok())
            .ok_or("invalid war.election time, expected HH:MM")?;
        Ok(Self {
            repeat,
            day,
            seconds: i64::from(time.hour()) * HOUR + i64::from(time.minute()) * 60,
        })
    }

    pub(super) fn from_table(table: &toml::Table) -> Result<Self, &'static str> {
        if table.len() != 3 {
            return Err("war.election expects every, day and time");
        }
        let every = table
            .get("every")
            .and_then(toml::Value::as_str)
            .ok_or("missing war.election.every")?;
        let day = table
            .get("day")
            .and_then(toml::Value::as_integer)
            .and_then(|day| u8::try_from(day).ok())
            .ok_or("missing or invalid war.election.day")?;
        let time = table
            .get("time")
            .and_then(toml::Value::as_str)
            .ok_or("missing war.election.time")?;
        Self::new(every, day, time)
    }

    fn next(self, after: i64, offset: i16) -> Option<i64> {
        let seconds = i64::from(offset) * 60;
        let realm = after.saturating_add(seconds);
        let today = realm.div_euclid(DAY);
        match self.repeat {
            Repeat::Month => {
                let date = OffsetDateTime::from_unix_timestamp(realm).ok()?;
                let mut day = time::Date::from_calendar_date(date.year(), date.month(), self.day).ok()?;
                let bound = day.midnight().assume_utc().unix_timestamp() + self.seconds;
                if bound <= realm {
                    let month = date.month().next();
                    let year = date.year() + i32::from(month == time::Month::January);
                    day = time::Date::from_calendar_date(year, month, self.day).ok()?;
                }
                Some(day.midnight().assume_utc().unix_timestamp() + self.seconds - seconds)
            }
            Repeat::Weeks(weeks) => {
                let first = 3 + i64::from(self.day);
                let period = 7 * weeks;
                let base = first + (today - first).div_euclid(period) * period;
                let candidate = base * DAY + self.seconds;
                Some(candidate + if candidate <= realm { period * DAY } else { 0 } - seconds)
            }
        }
    }
}

fn phase(election: &Election, now: i64) -> ElectionPhase {
    if election.finished || now >= election.ends || now < election.nomination {
        ElectionPhase::None
    } else if now < election.starts {
        ElectionPhase::Nomination
    } else if election.special {
        ElectionPhase::ImpeachmentElection
    } else {
        ElectionPhase::Election
    }
}

fn when(time: i64) -> Option<u64> {
    time.try_into().ok()
}

fn can_vote(phase: ElectionPhase) -> bool {
    matches!(
        phase,
        ElectionPhase::Election | ElectionPhase::ImpeachmentElection
    )
}

fn winner(row: &Election) -> Option<CharId> {
    let mut counts = std::collections::BTreeMap::<_, usize>::new();
    for &candidate in row.votes.values() {
        *counts.entry(candidate).or_default() += 1;
    }
    row.nominees
        .iter()
        .rev()
        .max_by_key(|candidate| counts.get(&candidate.character).copied().unwrap_or_default())
        .map(|row| row.character)
}

fn set_ruler(rows: &mut NationRows, ruler: Option<CharId>, now: i64) {
    if rows.nation.ruler != ruler {
        rows.nation.ruler = ruler;
        rows.nation.term_started = now;
        rows.nation.item_given = false;
        rows.nation.introduction.clear();
        rows.impeachment = None;
    }
}

impl Wars {
    pub(crate) fn impeachment_money(&self, money: u64) -> u64 {
        money.saturating_sub(self.data.rulers.impeach_cost)
    }

    fn scheduled_election(&self, after: i64) -> Option<Election> {
        let starts = self
            .settings
            .election?
            .next(after, self.settings.utc_offset_minutes)?;
        Some(self.election_at(starts, false))
    }

    fn election_at(&self, starts: i64, special: bool) -> Election {
        Election {
            starts,
            ends: starts.saturating_add(self.data.rulers.election_hours * HOUR),
            nomination: starts.saturating_sub(self.data.rulers.nominate_hours * HOUR),
            special,
            ..Election::default()
        }
    }

    async fn find_character(
        storage: &StorageHandle,
        world: WorldId,
        name: Option<&str>,
    ) -> Result<Option<Character>, Error> {
        let Some(name) = name else { return Ok(None) };
        Ok(storage
            .get_character_by_name(world, name)?
            .await?
            .filter(|row| row.deleted_at.is_none() && row.slot.is_some()))
    }

    async fn active_character(
        storage: &StorageHandle,
        id: CharId,
        world: WorldId,
        nation: u8,
    ) -> Result<Option<Character>, Error> {
        Ok(storage.load_character(id)?.await?.filter(|character| {
            character.deleted_at.is_none()
                && character.slot.is_some()
                && character.world == world
                && character.nation == nation
        }))
    }

    async fn is_senator(&self, simulation: &Simulation, character: &Character, view: &Value) -> bool {
        self.call_rule("senator", std::slice::from_ref(view))
            .await
            .and_then(|value| value.as_bool())
            .unwrap_or_else(|| {
                simulation.clans(character.world).is_some_and(|clans| {
                    clans
                        .ranked_chiefs(
                            character.nation,
                            self.data.rulers.senator_ranking,
                            self.data.rulers.senators,
                        )
                        .contains(&character.id)
                })
            })
    }

    async fn senate(
        &self,
        simulation: &Simulation,
        world: WorldId,
        nation: u8,
    ) -> Result<Vec<CharId>, Error> {
        let settings = &self.data.rulers;
        let scripted = if let Some(host) = &self.rules {
            host.lock().await.is_scripted("senator")
        } else {
            false
        };
        if !scripted {
            return Ok(simulation.clans(world).map_or_else(Vec::new, |clans| {
                clans.ranked_chiefs(nation, settings.senator_ranking, settings.senators)
            }));
        }
        let online: std::collections::BTreeMap<_, _> = simulation
            .world_sessions(world)
            .into_iter()
            .map(|session| (session.char_id, session))
            .collect();
        let mut senators = Vec::new();
        let mut after = None;
        loop {
            let page = simulation
                .storage
                .list_all_characters(Some(world), false, after, 100)?
                .await?;
            after = page.last().map(|row| row.id);
            if after.is_none() {
                break;
            }
            for mut row in page
                .into_iter()
                .filter(|row| row.nation == nation && row.slot.is_some())
            {
                if let Some(session) = online.get(&row.id) {
                    row.state = session.state.borrow().clone();
                }
                let projected = simulation
                    .stats
                    .view(&row, 0)
                    .await
                    .map_err(|_| Error::RewardBusy)?;
                let view = crate::zone::rules::CharacterRuleInput::live(
                    &row,
                    &projected.rule_stats.base,
                    projected.spawn.form,
                    projected.spawn.state,
                    projected.rule_stats.equipment.clone(),
                    projected.rule_stats.inventory_profile.as_deref(),
                )
                .for_player_rule(&projected.rule_stats)
                .into_value();
                if self.is_senator(simulation, &row, &view).await {
                    senators.push(row.id);
                }
            }
        }
        Ok(senators)
    }

    pub(super) async fn tick_rulers(
        &self,
        ctx: &Context<'_>,
        runtime: &World,
        now: i64,
    ) -> Result<(), Error> {
        self.advance_map_vote(ctx.storage, ctx.world, runtime, now)
            .await?;
        let nations = if self.settings.election.is_some() {
            self.data
                .nations
                .keys()
                .copied()
                .filter(|nation| *nation != 0)
                .collect()
        } else {
            runtime.ruler_state().nations.keys().copied().collect::<Vec<_>>()
        };
        for nation in nations {
            self.advance_nation(ctx.simulation, ctx.world, runtime, nation, now)
                .await?;
        }
        Ok(())
    }

    async fn advance_nation(
        &self,
        simulation: &Simulation,
        world: WorldId,
        runtime: &World,
        nation: u8,
        now: i64,
    ) -> Result<(), Error> {
        let _guard = runtime.ruler_writes.lock().await;
        let mut rows = self.nation_rows(runtime, nation);
        let before = rows.clone();
        let mut elected = None;
        if rows.impeachment.as_ref().is_some_and(|row| now >= row.ends)
            && let Some(ballot) = rows.impeachment.take()
            && ballot.public
            && rows.nation.ruler == Some(ballot.ruler)
        {
            let yes = ballot.public_votes.values().filter(|&&vote| vote).count();
            if yes > ballot.public_votes.len() - yes {
                set_ruler(&mut rows, None, ballot.ends);
                let mut election = self.election_at(
                    ballot.ends.saturating_add(self.data.rulers.reelect_hours * HOUR),
                    true,
                );
                election.nomination = election.nomination.max(ballot.ends);
                rows.election = Some(election);
            }
        }
        if let Some(row) = rows
            .election
            .as_mut()
            .filter(|row| !row.finished && now >= row.ends)
        {
            let finished = row.ends;
            let winner = winner(row);
            row.finished = true;
            if let Some(id) = winner
                && let Some(character) =
                    Self::active_character(&simulation.storage, id, world, nation).await?
            {
                set_ruler(&mut rows, Some(id), finished);
                rows.nation.term_started = finished;
                rows.nation.item_given = false;
                elected = Some(character);
            }
        }
        let after = now.saturating_sub(self.data.rulers.election_hours * HOUR);
        if rows.election.as_ref().is_none_or(|row| row.finished)
            && let Some(election) = self.scheduled_election(after)
            && election.nomination <= now
            && rows
                .election
                .as_ref()
                .is_none_or(|row| row.starts < election.starts)
        {
            rows.election = Some(election);
        }
        let weather_ended = rows.nation.weather.is_some_and(|weather| now >= weather.until);
        if weather_ended {
            rows.nation.weather = None;
        }
        if before != rows {
            self.write_rulers(
                &simulation.storage,
                world,
                runtime,
                Change {
                    nation: Some((nation, rows.clone())),
                    ..Change::default()
                },
            )
            .await?;
        }
        drop(_guard);
        if before.nation.ruler != rows.nation.ruler || elected.is_some() {
            self.publish_ruler(simulation, world, runtime, before.nation.ruler, elected.as_ref());
        }
        if let Some(character) = elected {
            self.ruler_notice(
                simulation,
                world,
                "ruler_elected",
                nation,
                vec![
                    self.nation_arg(nation),
                    crate::notice_args::plain_arg(&character.name),
                ],
            );
        }
        if weather_ended {
            self.refresh_royal_weather(simulation, world, nation);
        }
        Ok(())
    }

    pub(crate) async fn election(
        &self,
        simulation: &Simulation,
        character: &Character,
        view: Value,
        request: ElectionRequest,
        allowed: bool,
    ) -> ElectionReply {
        let mut reply = ElectionReply {
            op: request.op,
            code: WkcCode::NotAllowed,
            phase: None,
            starts: None,
            ends: None,
            nominees: Vec::new(),
            text: None,
        };
        if allowed
            && character.nation != 0
            && let Some(runtime) = self.worlds.get(&character.world)
        {
            let result = self
                .election_request(simulation, runtime, character, view, request, &mut reply)
                .await;
            reply.code = result.unwrap_or_else(failed);
        }
        reply
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "request and its projected reply are separate"
    )]
    async fn election_request(
        &self,
        simulation: &Simulation,
        runtime: &World,
        character: &Character,
        view: Value,
        request: ElectionRequest,
        reply: &mut ElectionReply,
    ) -> Result<WkcCode, Error> {
        use ElectionOp as Op;
        let now = self.wall_time();
        self.advance_nation(simulation, character.world, runtime, character.nation, now)
            .await?;
        let _guard = runtime.ruler_writes.lock().await;
        let mut rows = self.nation_rows(runtime, character.nation);
        if request.op == Op::Schedule {
            let next = rows
                .election
                .as_ref()
                .filter(|row| !row.finished)
                .cloned()
                .or_else(|| self.scheduled_election(now));
            reply.phase = Some(next.as_ref().map_or(ElectionPhase::None, |row| {
                if row.special {
                    ElectionPhase::ImpeachmentElection
                } else {
                    phase(row, now)
                }
            }));
            if let Some(next) = next {
                reply.starts = when(next.starts);
                reply.ends = when(next.ends);
            }
            return Ok(WkcCode::Ok);
        }
        let Some(row) = rows.election.as_mut() else {
            return Ok(WkcCode::NotOpen);
        };
        let current = phase(row, now);
        let open = match request.op {
            Op::Nominate | Op::TurnDown | Op::PostPlan => current == ElectionPhase::Nomination,
            Op::Vote => can_vote(current),
            _ => current != ElectionPhase::None,
        };
        if !open {
            return Ok(WkcCode::NotOpen);
        }
        if matches!(
            (request.op, request.name.is_some(), request.text.is_some()),
            (Op::Nominate | Op::Vote | Op::Plan, false, _)
                | (Op::PostPlan, true, _)
                | (Op::Nominate | Op::Vote | Op::Plan, _, true)
                | (Op::TurnDown | Op::Nominees | Op::Plans, true, _)
                | (Op::TurnDown | Op::Nominees | Op::Plans, _, true)
        ) {
            return Ok(WkcCode::Invalid);
        }
        let caller = character.id;
        let storage = &simulation.storage;
        match request.op {
            Op::Nominate => {
                if !self.is_senator(simulation, character, &view).await {
                    return Ok(WkcCode::NotAllowed);
                }
                if row.nominations.contains(&caller) {
                    return Ok(WkcCode::Already);
                }
                let Some(candidate) =
                    Self::find_character(storage, character.world, request.name.as_deref()).await?
                else {
                    return Ok(WkcCode::NotFound);
                };
                if candidate.nation != character.nation {
                    return Ok(WkcCode::OtherNation);
                }
                if row.withdrawn.contains(&candidate.id)
                    || row.nominees.iter().any(|row| row.character == candidate.id)
                {
                    return Ok(WkcCode::Already);
                }
                if row.nominees.len() >= self.data.rulers.nominees {
                    return Ok(WkcCode::Full);
                }
                row.nominations.insert(caller);
                row.nominees.push(Nominee {
                    character: candidate.id,
                    plan: None,
                });
            }
            Op::TurnDown => {
                let Some(index) = row
                    .nominees
                    .iter()
                    .position(|nominee| nominee.character == caller)
                else {
                    return Ok(WkcCode::NotNominee);
                };
                row.nominees.remove(index);
                row.withdrawn.insert(caller);
            }
            Op::PostPlan => {
                let Some(nominee) = row
                    .nominees
                    .iter_mut()
                    .find(|nominee| nominee.character == caller)
                else {
                    return Ok(WkcCode::NotNominee);
                };
                match self
                    .data
                    .rulers
                    .clean(request.text.as_deref(), self.data.rulers.plan_max, true)
                {
                    Ok(text) => nominee.plan = Some(text),
                    Err(code) => return Ok(code),
                }
            }
            Op::Vote | Op::Plan => {
                if request.op == Op::Vote {
                    if character.state.level < self.data.rulers.vote_level {
                        return Ok(WkcCode::Level);
                    }
                    if row.votes.contains_key(&caller) {
                        return Ok(WkcCode::Already);
                    }
                }
                let Some(candidate) =
                    Self::find_character(storage, character.world, request.name.as_deref()).await?
                else {
                    return Ok(WkcCode::NotNominee);
                };
                let Some(nominee) = row
                    .nominees
                    .iter()
                    .find(|nominee| nominee.character == candidate.id)
                else {
                    return Ok(WkcCode::NotNominee);
                };
                if request.op == Op::Plan {
                    reply.text.clone_from(&nominee.plan);
                    return Ok(if reply.text.is_some() {
                        WkcCode::Ok
                    } else {
                        WkcCode::Nothing
                    });
                }
                row.votes.insert(caller, candidate.id);
            }
            Op::Nominees | Op::Plans => {
                for nominee in &row.nominees {
                    if let Some(candidate) =
                        Self::active_character(storage, nominee.character, character.world, character.nation)
                            .await?
                    {
                        let clan = simulation
                            .clans(character.world)
                            .and_then(|clans| clans.tag(candidate.id).clan)
                            .map(|tag| ClanTag {
                                clan: tag.id,
                                name: tag.name,
                                symbol: tag.symbol,
                            });
                        reply.nominees.push(ElectionNominee {
                            name: candidate.name,
                            clan,
                        });
                    }
                }
                return Ok(WkcCode::Ok);
            }
            Op::Schedule => return Ok(WkcCode::Invalid),
        }
        self.write_rulers(
            storage,
            character.world,
            runtime,
            Change {
                nation: Some((character.nation, rows)),
                ..Change::default()
            },
        )
        .await?;
        Ok(WkcCode::Ok)
    }

    pub(crate) async fn impeach(
        &self,
        simulation: &Simulation,
        character: &Character,
        view: Value,
        request: ImpeachRequest,
        allowed: bool,
    ) -> (ImpeachReply, bool) {
        let op = match request.op {
            ImpeachRequestOp::Propose => ImpeachReplyOp::Propose,
            ImpeachRequestOp::SenateVote => ImpeachReplyOp::SenateVote,
            ImpeachRequestOp::PublicVote => ImpeachReplyOp::PublicVote,
            ImpeachRequestOp::Status => ImpeachReplyOp::Status,
            ImpeachRequestOp::Supporters => ImpeachReplyOp::Supporters,
        };
        let mut reply = ImpeachReply {
            op,
            code: WkcCode::NotAllowed,
            phase: None,
            ends: None,
            names: Vec::new(),
        };
        if allowed
            && character.nation != 0
            && let Some(runtime) = self.worlds.get(&character.world)
        {
            let result = self
                .impeach_request(simulation, runtime, character, &view, request, &mut reply)
                .await;
            match result {
                Ok((code, charged)) => {
                    reply.code = code;
                    return (reply, charged);
                }
                Err(error) => reply.code = failed(error),
            }
        }
        (reply, false)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "request and its projected reply are separate"
    )]
    async fn impeach_request(
        &self,
        simulation: &Simulation,
        runtime: &World,
        character: &Character,
        view: &Value,
        request: ImpeachRequest,
        reply: &mut ImpeachReply,
    ) -> Result<(WkcCode, bool), Error> {
        use ImpeachRequestOp as Op;
        let refusal = |code| Ok((code, false));
        let voting = matches!(request.op, Op::SenateVote | Op::PublicVote);
        if voting != request.in_favour.is_some() || (request.npc.is_none() && request.op != Op::SenateVote) {
            return refusal(WkcCode::Invalid);
        }
        let (world, nation, caller) = (character.world, character.nation, character.id);
        let now = self.wall_time();
        self.advance_nation(simulation, world, runtime, nation, now)
            .await?;
        let _guard = runtime.ruler_writes.lock().await;
        let mut rows = self.nation_rows(runtime, nation);
        let mut payment = None;
        let mut prompt = None;
        let storage = &simulation.storage;
        let settings = &self.data.rulers;
        match request.op {
            Op::Propose => {
                if !self.is_senator(simulation, character, view).await {
                    return refusal(WkcCode::NotSenator);
                }
                let Some(ruler) = rows.nation.ruler else {
                    return refusal(WkcCode::NoRuler);
                };
                if rows.impeachment.is_some() {
                    return refusal(WkcCode::InProgress);
                }
                let next = rows
                    .election
                    .as_ref()
                    .filter(|row| !row.finished)
                    .cloned()
                    .or_else(|| self.scheduled_election(now));
                if next.is_some_and(|row| row.starts.saturating_sub(now) <= settings.blackout_days * DAY) {
                    return refusal(WkcCode::TooSoon);
                }
                let Some(money) = character.state.money.checked_sub(settings.impeach_cost) else {
                    return refusal(WkcCode::NotEnoughMoney);
                };
                let senators = self.senate(simulation, world, nation).await?;
                if !senators.contains(&caller) {
                    return refusal(WkcCode::NotSenator);
                }
                let ends = now.saturating_add(settings.senate_hours * HOUR);
                let prompted: std::collections::BTreeSet<_> = simulation
                    .world_sessions(world)
                    .into_iter()
                    .filter(|player| player.resident_zone().is_some() && senators.contains(&player.char_id))
                    .map(|player| player.char_id)
                    .collect();
                prompt = Some((prompted.clone(), ends));
                rows.impeachment = Some(Impeachment {
                    ruler,
                    ends,
                    public: false,
                    senators,
                    prompted,
                    senate_votes: Default::default(),
                    public_votes: Default::default(),
                });
                payment = Some(payout(
                    character,
                    money,
                    None,
                    simulation.inventory.companion_area(),
                ));
            }
            Op::SenateVote | Op::PublicVote => {
                let Some(row) = rows
                    .impeachment
                    .as_mut()
                    .filter(|row| row.public == (request.op == Op::PublicVote))
                else {
                    return refusal(WkcCode::NotInProgress);
                };
                let Some(vote) = request.in_favour else {
                    return refusal(WkcCode::Invalid);
                };
                let votes = if row.public {
                    if character.state.level < settings.vote_level {
                        return refusal(WkcCode::Level);
                    }
                    &mut row.public_votes
                } else {
                    if !row.senators.contains(&caller) {
                        return refusal(WkcCode::NotSenator);
                    }
                    if request.npc.is_none() && !row.prompted.contains(&caller) {
                        return refusal(WkcCode::NotAllowed);
                    }
                    &mut row.senate_votes
                };
                if votes.contains_key(&caller) {
                    return refusal(WkcCode::Already);
                }
                votes.insert(caller, vote);
                if !row.public
                    && votes.values().filter(|&&vote| vote).count() >= row.senators.len().div_ceil(2)
                {
                    row.public = true;
                    row.ends = now.saturating_add(settings.public_hours * HOUR);
                }
            }
            Op::Status | Op::Supporters => {
                let Some(row) = rows.impeachment else {
                    return refusal(WkcCode::NotInProgress);
                };
                reply.phase = Some(if row.public {
                    ImpeachPhase::Public
                } else {
                    ImpeachPhase::Senate
                });
                reply.ends = when(row.ends);
                if request.op == Op::Supporters {
                    for (&id, &vote) in &row.senate_votes {
                        if vote && let Some(row) = Self::active_character(storage, id, world, nation).await? {
                            if reply.names.len() == 64 {
                                reply.names.clear();
                                return refusal(WkcCode::Full);
                            }
                            reply.names.push(row.name);
                        }
                    }
                }
                return refusal(WkcCode::Ok);
            }
        }
        let charged = payment.is_some();
        if let Some(row) = &rows.impeachment {
            reply.phase = Some(if row.public {
                ImpeachPhase::Public
            } else {
                ImpeachPhase::Senate
            });
            reply.ends = when(row.ends);
        }
        self.write_rulers(
            storage,
            world,
            runtime,
            Change {
                nation: Some((nation, rows)),
                payout: payment,
                ..Change::default()
            },
        )
        .await?;
        if let Some((senators, ends)) = prompt {
            let notice = ServerMessage::ImpeachReply(ImpeachReply {
                op: ImpeachReplyOp::Prompt,
                code: WkcCode::Ok,
                phase: Some(ImpeachPhase::Senate),
                ends: when(ends),
                names: Vec::new(),
            });
            for player in simulation.world_sessions(world) {
                if senators.contains(&player.char_id) {
                    player.send_if_resident(notice.clone());
                }
            }
        }
        Ok((WkcCode::Ok, charged))
    }

    pub(crate) async fn gm_rulers(
        &self,
        ctx: &Context<'_>,
        admin: crate::gm::ruler_line::RulerAdmin<'_>,
    ) -> (bool, String) {
        use crate::gm::ruler_line::RulerAction;
        let nation = admin.nation;
        if !self.data.nations.contains_key(&nation) {
            return (false, "invalid".into());
        }
        let Some(runtime) = self.worlds.get(&ctx.world) else {
            return (false, "invalid".into());
        };
        let result = async {
            let now = self.wall_time();
            self.advance_nation(ctx.simulation, ctx.world, runtime, nation, now)
                .await?;
            let _guard = runtime.ruler_writes.lock().await;
            let mut rows = self.nation_rows(runtime, nation);
            let previous = rows.nation.ruler;
            let mut next = None;
            match admin.action {
                RulerAction::Set(name) => {
                    let Some(character) = Self::find_character(ctx.storage, ctx.world, Some(name))
                        .await?
                        .filter(|row| row.nation == nation)
                    else {
                        return Ok(WkcCode::NotFound);
                    };
                    set_ruler(&mut rows, Some(character.id), now);
                    next = Some(character);
                }
                RulerAction::Clear => set_ruler(&mut rows, None, now),
                RulerAction::StartElection if rows.election.as_ref().is_none_or(|row| row.finished) => {
                    rows.election =
                        Some(self.election_at(now + self.data.rulers.nominate_hours * HOUR, false));
                }
                RulerAction::StartElection | RulerAction::EndElection => {
                    let Some(row) = rows.election.as_mut().filter(|row| !row.finished) else {
                        return Ok(WkcCode::NotOpen);
                    };
                    if now < row.starts {
                        row.nomination = row.nomination.min(now);
                        row.starts = now;
                        row.ends = now + self.data.rulers.election_hours * HOUR;
                    } else if admin.action == RulerAction::EndElection {
                        row.ends = now;
                    } else {
                        return Ok(WkcCode::Already);
                    }
                }
            }
            self.write_rulers(
                ctx.storage,
                ctx.world,
                runtime,
                Change {
                    nation: Some((nation, rows)),
                    ..Change::default()
                },
            )
            .await?;
            drop(_guard);
            if matches!(admin.action, RulerAction::Set(_) | RulerAction::Clear) {
                self.publish_ruler(ctx.simulation, ctx.world, runtime, previous, next.as_ref());
            } else {
                self.advance_nation(ctx.simulation, ctx.world, runtime, nation, now)
                    .await?;
            }
            Ok(WkcCode::Ok)
        }
        .await;
        match result {
            Ok(WkcCode::Ok) => (true, format!("nation {nation} updated")),
            Ok(code) => (false, format!("{code:?}")),
            Err(error) => (false, format!("{:?}", failed(error))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_war_11_election_recurrence_uses_realm_time_and_sunday_epoch() {
        let weekly = ElectionSchedule::new("weeks:2", 0, "02:00").unwrap();
        assert_eq!(weekly.next(3 * DAY - 1, 120), Some(3 * DAY));
        assert_eq!(weekly.next(3 * DAY, 120), Some(17 * DAY));
        let monthly = ElectionSchedule::new("month", 1, "01:00").unwrap();
        assert_eq!(monthly.next(-HOUR * 2, 120), Some(-HOUR));
        assert_eq!(monthly.next(-HOUR, 120), Some(31 * DAY - HOUR));
        assert!(ElectionSchedule::new("month", 29, "12:00").is_err());
        assert!(ElectionSchedule::new("weeks:53", 0, "12:00").is_err());
        assert!(ElectionSchedule::new("weeks:1", 7, "12:00").is_err());
        assert!(ElectionSchedule::new("weeks:1", 1, "24:00").is_err());
    }

    fn ballot(nominees: &[u64], votes: &[(u64, u64)]) -> Election {
        Election {
            nominees: nominees
                .iter()
                .map(|&id| Nominee {
                    character: CharId(id),
                    plan: None,
                })
                .collect(),
            votes: votes
                .iter()
                .map(|&(voter, choice)| (CharId(voter), CharId(choice)))
                .collect(),
            ..Election::default()
        }
    }

    /// WAR-091: the nominee with the most votes wins; ties go to the earliest nomination; with no
    /// nominee nobody wins.
    #[test]
    fn war_091_the_most_votes_win_and_ties_go_to_the_earliest_nomination() {
        assert_eq!(
            winner(&ballot(&[10, 20, 30], &[(1, 20), (2, 30), (3, 20)])),
            Some(CharId(20))
        );
        assert_eq!(
            winner(&ballot(&[10, 20, 30], &[(1, 30), (2, 20)])),
            Some(CharId(20))
        );
        assert_eq!(winner(&ballot(&[10, 20], &[])), Some(CharId(10)));
        assert_eq!(winner(&ballot(&[], &[(1, 20)])), None);
    }

    /// WAR-091: nomination runs from `nomination` until `starts`, the election until `ends`; a
    /// finished election is closed even inside that window, and an unfinished one past `ends`.
    #[test]
    fn war_091_election_phases_follow_the_window_and_close_once_finished() {
        let mut row = Election {
            nomination: 100,
            starts: 200,
            ends: 300,
            ..Election::default()
        };
        let phases = |row: &Election| [99, 100, 199, 200, 299, 300].map(|now| phase(row, now));
        use ElectionPhase::{Election as Vote, Nomination, None as Closed};
        assert_eq!(phases(&row), [Closed, Nomination, Nomination, Vote, Vote, Closed]);
        row.special = true;
        assert_eq!(phase(&row, 250), ElectionPhase::ImpeachmentElection);
        row.finished = true;
        assert_eq!(phases(&row), [Closed; 6]);
    }

    /// WAR-091: an every-N-weeks election counts whole periods from the first such weekday after
    /// the epoch, however many have passed.
    #[test]
    fn war_091_a_weekly_election_counts_whole_periods_since_the_epoch() {
        let weekly = ElectionSchedule::new("weeks:2", 0, "02:00").unwrap();
        // Day 75 is two days into the sixth two-week period from day 3 (73): the next is day 87.
        assert_eq!(weekly.next(75 * DAY, 0), Some(87 * DAY + 2 * HOUR));
        assert_eq!(weekly.next(73 * DAY, 0), Some(73 * DAY + 2 * HOUR));
    }

    /// WAR-091: `day` counts weekdays from Sunday, so a weekly election on day 2 falls on the
    /// Tuesdays (day 5 after the epoch and every seven days on), the same day until its time and
    /// a week later after it.
    #[test]
    fn war_091_a_weekly_election_falls_on_its_weekday() {
        let tuesdays = ElectionSchedule::new("weeks:1", 2, "02:00").unwrap();
        // Day 75 is a Tuesday (5 + 7 * 10).
        assert_eq!(tuesdays.next(75 * DAY, 0), Some(75 * DAY + 2 * HOUR));
        assert_eq!(tuesdays.next(75 * DAY + 2 * HOUR, 0), Some(82 * DAY + 2 * HOUR));
        assert_eq!(tuesdays.next(78 * DAY, 0), Some(82 * DAY + 2 * HOUR));
    }

    /// WAR-091: a monthly election whose day has passed in December comes on that day of January
    /// of the next year.
    #[test]
    fn war_091_a_monthly_election_after_december_moves_to_the_next_year() {
        let monthly = ElectionSchedule::new("month", 1, "01:00").unwrap();
        // 15 December 1970 (day 348) to 1 January 1971 (day 365), 01:00.
        assert_eq!(monthly.next(348 * DAY, 0), Some(365 * DAY + HOUR));
    }

    /// WAR-091: `war.election` takes exactly `every`, `day` and `time`; a key more or fewer is
    /// refused.
    #[test]
    fn war_091_the_election_table_takes_exactly_every_day_and_time() {
        let table = |text: &str| text.parse::<toml::Table>().unwrap();
        assert_eq!(
            ElectionSchedule::from_table(&table("every = 'weeks:2'\nday = 0\ntime = '02:00'")),
            ElectionSchedule::new("weeks:2", 0, "02:00")
        );
        assert!(ElectionSchedule::from_table(&table("every = 'weeks:2'\nday = 0")).is_err());
        assert!(
            ElectionSchedule::from_table(&table("every = 'weeks:2'\nday = 0\ntime = '02:00'\nextra = 1"))
                .is_err()
        );
    }
}
