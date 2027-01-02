//! Scores, results and rewards of event rooms (specs/4H ROM-025, ROM-030 to ROM-032) and the room's notices
//! (ROM-040 `start`, `won`, `lost`, `draw`). A room's [`Score`] and [`Decision`] live in its [`Play`]; the room's zone
//! counts its kills ([`kill`]), the war tick decides by time and empty teams, sends the scores, announces a result,
//! pays its rewards and moves everyone out ([`tick`]).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use cs_proto::{Notice, RoomEventPhase, RoomEventState, ServerMessage, WkcCode};
use cs_script::Value;
use cs_storage::{CharId, WorldId};
use tokio::time::Instant;

use super::Seat;
use super::events::{Definition, Style};
use super::play::{Play, playing, residents, scores, whole_seconds};
use crate::zone::{RoomGrant, Simulation, ZoneKey, ZoneSession};

/// `RoomEventState.winner` of a squad that won.
pub(crate) const SQUAD_WON: u8 = 255;
/// ROM-021: score changes reach the room at most twice a second.
const SCORE_INTERVAL: Duration = Duration::from_millis(500);
/// ROM-031: how often a reward refused as busy is asked for, and how long apart.
const REWARD_ATTEMPTS: u32 = 25;
const REWARD_RETRY: Duration = Duration::from_millis(200);

/// One player's tally in a room (ROM-031's `tally`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    /// Players of the other team and NPCs it landed the last strike on.
    pub(crate) kills: u32,
    pub(crate) deaths: u32,
    pub(crate) score: u32,
    /// Time in the room during play.
    pub(crate) seconds: Duration,
}

impl Tally {
    pub(crate) fn view(&self) -> Value {
        Value::record([
            ("kills", Value::Int(self.kills.into())),
            ("deaths", Value::Int(self.deaths.into())),
            ("score", Value::Int(self.score.into())),
            (
                "seconds",
                Value::Int(
                    i64::try_from(self.seconds.as_secs())
                        .unwrap_or(i64::MAX)
                        .min(u32::MAX.into()),
                ),
            ),
        ])
    }
}

/// ROM-025: a room's scores, by team (a `teams` event's nations; team 0 is a squad), and its players' tallies.
#[derive(Debug, Clone, Default)]
pub(crate) struct Score {
    pub(crate) teams: BTreeMap<u8, i32>,
    /// Players of the other team killed, by team (`more_kills`).
    pub(crate) kills: BTreeMap<u8, u32>,
    pub(crate) tallies: BTreeMap<CharId, Tally>,
    /// A change not yet sent, and when the last one was (ROM-021).
    dirty: bool,
    sent: Option<Instant>,
    /// ROM-030: since when each team has had no player in the room.
    empty_since: BTreeMap<u8, Instant>,
    /// Up to when the players' seconds are counted.
    pub(crate) counted: Option<Instant>,
}

impl Score {
    fn add(&mut self, team: u8, striker: CharId, points: u16, player: bool) {
        let entry = self.teams.entry(team).or_default();
        *entry = entry.saturating_add(i32::from(points));
        if player {
            let kills = self.kills.entry(team).or_default();
            *kills = kills.saturating_add(1);
        }
        let tally = self.tallies.entry(striker).or_default();
        tally.kills = tally.kills.saturating_add(1);
        tally.score = tally.score.saturating_add(u32::from(points));
        self.dirty |= points > 0;
    }
}

/// How a result ends for one team (ROM-031's `outcome`, ROM-040's notices).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Won,
    Lost,
    Draw,
}

impl Outcome {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Won => "won",
            Self::Lost => "lost",
            Self::Draw => "draw",
        }
    }
}

/// ROM-030: a room's result.
#[derive(Debug, Clone)]
pub(crate) struct Decision {
    /// A nation, [`SQUAD_WON`], or none: a draw for `teams`, a loss for a `squad`.
    pub(crate) winner: Option<u8>,
    /// What decided it: a `decide` kind, `empty` (a team left), `time` (no kind named a winner) or `gm`.
    pub(crate) by: &'static str,
    pub(crate) at: Instant,
    announced: bool,
    /// Every player's payment is queued (Q-2693): the room may move everyone out.
    paid: bool,
    moving: bool,
}

impl Decision {
    fn new(winner: Option<u8>, by: &'static str, at: Instant) -> Self {
        Self {
            winner,
            by,
            at,
            announced: false,
            paid: false,
            moving: false,
        }
    }
}

/// The teams of an event's rooms: its two nations for `teams`, team 0 for a `squad`.
fn teams(definition: &Definition) -> Vec<u8> {
    match definition.style {
        Style::Teams => definition.nations.clone(),
        Style::Squad => vec![0],
    }
}

fn winner_of(definition: &Definition, team: u8) -> u8 {
    match definition.style {
        Style::Teams => team,
        Style::Squad => SQUAD_WON,
    }
}

/// How `winner` ends for `team`.
pub(crate) fn outcome(definition: &Definition, winner: Option<u8>, team: u8) -> Outcome {
    match winner {
        None if definition.style == Style::Teams => Outcome::Draw,
        None => Outcome::Lost,
        Some(winner) if winner == winner_of(definition, team) => Outcome::Won,
        Some(_) => Outcome::Lost,
    }
}

/// The team `character` plays for among a room's seats for `definition`'s event: its seat's nation, 0 in a squad;
/// none for an onlooker or anyone not seated there.
fn team(definition: &Definition, seats: &[(CharId, Seat)], character: CharId) -> Option<u8> {
    seats
        .iter()
        .find(|(id, seat)| *id == character && seat.event == definition.id && seat.event != 0)
        .map(|(_, seat)| match definition.style {
            Style::Teams => seat.nation,
            Style::Squad => 0,
        })
}

fn decides(definition: &Definition, kind: &str) -> bool {
    definition.decide.iter().any(|decide| decide == kind)
}

/// What died in a room, as [`kill`] counts it.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Victim {
    Player(CharId),
    Npc {
        template: u32,
        /// Whether another NPC of the event's `boss` templates still lives in the room.
        boss_left: bool,
        /// Whether any other NPC still lives in the room.
        alive_left: bool,
    },
}

/// ROM-025, ROM-030: counts a kill in a room that plays, with `striker` the character that landed the last strike (a
/// familiar's, a summon's or an effect's owner). A player of the other team killed adds `kill_score` to the striker's
/// team, an NPC of `npc_score` its score. `boss`: the last living `boss` NPC's striker's team wins at once;
/// `cleared`: a squad wins at once when no NPC of the room is alive and no stage is left (the zone counts a stage
/// still to fire as an NPC left, ROM-024).
/// True when the kill decided the room.
pub(crate) fn kill(
    rooms: &super::Registry,
    key: ZoneKey,
    striker: Option<CharId>,
    victim: Victim,
    now: Instant,
) -> bool {
    let seats = rooms.seated_in(key);
    let mut signups = rooms.signups();
    let Some(play) = signups.plays.get_mut(&key).filter(|play| play.scoring()) else {
        return false;
    };
    let Some(definition) = rooms.definition(play.event) else {
        return false;
    };
    let striker_team =
        striker.and_then(|character| team(definition, &seats, character).map(|team| (character, team)));
    match victim {
        Victim::Player(character) => {
            let victim_team = team(definition, &seats, character);
            if victim_team.is_some() {
                let tally = play.score.tallies.entry(character).or_default();
                tally.deaths = tally.deaths.saturating_add(1);
            }
            if let (Some((striker, team)), Some(victim_team)) = (striker_team, victim_team)
                && team != victim_team
            {
                play.score.add(team, striker, definition.kill_score, true);
            }
        }
        Victim::Npc {
            template,
            boss_left,
            alive_left,
        } => {
            if let Some((striker, team)) = striker_team {
                let points = definition
                    .npc_score
                    .iter()
                    .find(|(scored, _)| *scored == template)
                    .map_or(0, |(_, points)| *points);
                play.score.add(team, striker, points, false);
                if decides(definition, "boss") && definition.boss.contains(&template) && !boss_left {
                    play.result = Some(Decision::new(Some(winner_of(definition, team)), "boss", now));
                    return true;
                }
            }
            if definition.style == Style::Squad && decides(definition, "cleared") && !alive_left {
                play.result = Some(Decision::new(Some(SQUAD_WON), "cleared", now));
                return true;
            }
        }
    }
    false
}

/// The nation with the strictly highest value, if one has it.
fn strictly_highest(values: impl Iterator<Item = (u8, i64)>) -> Option<u8> {
    let mut best: Option<(u8, i64)> = None;
    let mut tied = false;
    for (nation, value) in values {
        match best {
            Some((_, top)) if value == top => tied = true,
            Some((_, top)) if value < top => {}
            _ => {
                best = Some((nation, value));
                tied = false;
            }
        }
    }
    best.filter(|_| !tied).map(|(nation, _)| nation)
}

/// ROM-030 at the end of the time: `score` and `more_kills`, asked in order, name the team with the strictly highest
/// value; `boss` and `cleared` name none then. None naming a winner: a draw for `teams`, a loss for a `squad`.
fn at_time(definition: &Definition, score: &Score) -> (Option<u8>, &'static str) {
    if definition.style == Style::Teams {
        for kind in &definition.decide {
            let (by, values): (&'static str, &dyn Fn(u8) -> i64) = match kind.as_str() {
                "score" => ("score", &|nation| {
                    i64::from(score.teams.get(&nation).copied().unwrap_or(0))
                }),
                "more_kills" => ("more_kills", &|nation| {
                    i64::from(score.kills.get(&nation).copied().unwrap_or(0))
                }),
                _ => continue,
            };
            if let Some(winner) =
                strictly_highest(definition.nations.iter().map(|&nation| (nation, values(nation))))
            {
                return (Some(winner), by);
            }
        }
    }
    (None, "time")
}

/// ROM-040: a room notice in WAR-110's form (kind `war`) to `players`; nothing when the event names no string for it.
pub(crate) fn notice_room(definition: &Definition, name: &str, players: &[ZoneSession]) {
    let Some(message) = notice_message(definition, name) else {
        return;
    };
    for player in players {
        player.send_war(message.clone());
    }
}

fn notice_message(definition: &Definition, name: &str) -> Option<ServerMessage> {
    let text = definition.notices.get(name)?;
    let event = crate::notice_args::string_id_arg(&definition.name);
    (event.len() <= 64).then(|| {
        ServerMessage::Notice(Notice {
            kind: "war".into(),
            text: Some(text.clone()),
            args: vec![event],
            literal: None,
            from: None,
        })
    })
}

/// `RoomEventState { decided }` of `play`'s `result`, with the time left until the move out (ROM-021, ROM-032).
pub(crate) fn decided(
    simulation: &Simulation,
    world: WorldId,
    play: &Play,
    result: &Decision,
    now: Instant,
) -> ServerMessage {
    let wait = simulation
        .rooms(world)
        .and_then(|rooms| rooms.definition(play.event).map(|definition| definition.result))
        .unwrap_or_default();
    ServerMessage::RoomEventState(RoomEventState {
        event: play.event,
        phase: RoomEventPhase::Decided,
        code: WkcCode::Ok,
        joined: 0,
        scores: scores(simulation, world, play),
        winner: result.winner,
        seconds: Some(whole_seconds((result.at + wait).saturating_duration_since(now))),
    })
}

/// ROM-041 `room end <zone> <room> <nation>` (Q-2684): decides a playing room for `nation` now, with the result's
/// notices, rewards and move out. `Ok(false)` when the room plays no event (yet); refused for a room that has its result
/// already or a nation that plays no team there.
pub(crate) fn decide_for(
    simulation: &Simulation,
    world: WorldId,
    key: ZoneKey,
    nation: u8,
) -> Result<bool, String> {
    let Some(rooms) = simulation.rooms(world) else {
        return Ok(false);
    };
    let now = simulation.wars.instant();
    let mut signups = rooms.signups();
    let Some(play) = signups.plays.get_mut(&key).filter(|play| play.started.is_some()) else {
        return Ok(false);
    };
    if play.result.is_some() {
        return Err(format!("room {key} has its result already"));
    }
    let Some(definition) = rooms.definition(play.event) else {
        return Ok(false);
    };
    let winner = match definition.style {
        Style::Teams if definition.nations.contains(&nation) => nation,
        Style::Squad if definition.nations.contains(&nation) => SQUAD_WON,
        _ => return Err(format!("nation {nation} plays no team in room {key}")),
    };
    play.result = Some(Decision::new(Some(winner), "gm", now));
    Ok(true)
}

/// What [`tick`] does for one room after the registry's lock is released.
struct Due {
    key: ZoneKey,
    score: Option<ServerMessage>,
    announce: Option<(Play, Definition)>,
    move_out: bool,
}

/// One turn of the rooms that play, from the war tick on the world's clock: the players' seconds; ROM-030's empty
/// teams and end of the time; ROM-021's scores, at most twice a second; a new result announced and its rewards paid
/// (ROM-031); and, `result_seconds` after a result whose rewards are paid, everyone moved out (ROM-032).
pub(crate) fn tick(simulation: &Arc<Simulation>, world: WorldId, now: Instant) {
    let Some(rooms) = simulation.rooms(world) else {
        return;
    };
    let empty_after = rooms.settings().empty;
    let keys: Vec<ZoneKey> = rooms
        .signups()
        .plays
        .iter()
        .filter(|(_, play)| play.started.is_some())
        .map(|(key, _)| *key)
        .collect();
    for key in keys {
        let seats = rooms.seated_in(key);
        let present = residents(simulation, world, key);
        let due = {
            let mut signups = rooms.signups();
            let Some(play) = signups.plays.get_mut(&key) else {
                continue;
            };
            let Some(definition) = rooms.definition(play.event) else {
                continue;
            };
            let mut due = Due {
                key,
                score: None,
                announce: None,
                move_out: false,
            };
            if play.result.is_none() {
                let since = play.score.counted.replace(now).unwrap_or(now);
                let elapsed = now.saturating_duration_since(since);
                let mut counts: BTreeMap<u8, usize> =
                    teams(definition).into_iter().map(|team| (team, 0)).collect();
                for player in &present {
                    if let Some(team) = team(definition, &seats, player.char_id) {
                        let tally = play.score.tallies.entry(player.char_id).or_default();
                        tally.seconds = tally.seconds.saturating_add(elapsed);
                        *counts.entry(team).or_default() += 1;
                    }
                }
                let mut empty = Vec::new();
                for (&team, &count) in &counts {
                    if count > 0 {
                        play.score.empty_since.remove(&team);
                    } else if now
                        .saturating_duration_since(*play.score.empty_since.entry(team).or_insert(now))
                        >= empty_after
                    {
                        empty.push(team);
                    }
                }
                // ROM-030 (Q-2684): a team with nobody present for `empty_seconds` loses to one that is there; a room
                // with nobody present closes without a result (ROM-003), and so does an empty squad's.
                let stayed = counts
                    .iter()
                    .find(|(team, count)| **count > 0 && !empty.contains(team))
                    .map(|(team, _)| *team);
                if definition.style == Style::Teams
                    && empty.len() == 1
                    && let Some(winner) = stayed
                {
                    play.result = Some(Decision::new(Some(winner), "empty", now));
                } else if let Some(ends) = play.ends.filter(|ends| now >= *ends) {
                    let (winner, by) = at_time(definition, &play.score);
                    play.result = Some(Decision::new(winner, by, ends.max(now)));
                } else if play.score.dirty
                    && play
                        .score
                        .sent
                        .is_none_or(|sent| now.saturating_duration_since(sent) >= SCORE_INTERVAL)
                {
                    play.score.dirty = false;
                    play.score.sent = Some(now);
                    let left = play
                        .ends
                        .map_or(Duration::ZERO, |ends| ends.saturating_duration_since(now));
                    due.score = Some(playing(simulation, world, play, left));
                }
            }
            let snapshot = play.clone();
            if let Some(result) = play.result.as_mut() {
                if !result.announced {
                    result.announced = true;
                    due.announce = Some((snapshot, definition.clone()));
                } else if result.paid
                    && !result.moving
                    && now.saturating_duration_since(result.at) >= definition.result
                {
                    result.moving = true;
                    due.move_out = true;
                }
            }
            due
        };
        finish(simulation, world, &seats, &present, due);
    }
}

fn finish(
    simulation: &Arc<Simulation>,
    world: WorldId,
    seats: &[(CharId, Seat)],
    present: &[ZoneSession],
    due: Due,
) {
    let key = due.key;
    if let Some(message) = due.score {
        for player in present {
            player.send_war(message.clone());
        }
    }
    if let Some((play, definition)) = due.announce {
        announce(simulation, world, key, &play, &definition, seats, present);
    }
    if due.move_out {
        let simulation = simulation.clone();
        tokio::spawn(async move {
            if let Some(handle) = simulation.zone_at(world, key) {
                handle.revive_room_dead().await;
            }
            if let Err(error) = super::moves::end(&simulation, world, key).await {
                tracing::debug!(world, room = %key, %error, "a decided room could not be ended");
            }
        });
    }
}

/// ROM-030 to ROM-032, ROM-040: a result reaches the room (`RoomEventState { decided }`, and `won`, `lost` or `draw`
/// to each team's players), is logged, and its rewards are paid in a task of their own.
fn announce(
    simulation: &Arc<Simulation>,
    world: WorldId,
    key: ZoneKey,
    play: &Play,
    definition: &Definition,
    seats: &[(CharId, Seat)],
    present: &[ZoneSession],
) {
    let Some(result) = play.result.clone() else {
        return;
    };
    let message = decided(simulation, world, play, &result, simulation.wars.instant());
    for player in present {
        player.send_war(message.clone());
        if let Some(team) = team(definition, seats, player.char_id) {
            let outcome = outcome(definition, result.winner, team);
            if let Some(notice) = notice_message(definition, outcome.name()) {
                player.send_war(notice);
            }
        }
    }
    let played = play.started.map_or(0, |started| {
        result.at.saturating_duration_since(started).as_secs()
    });
    tracing::info!(
        world,
        event = play.event,
        run = play.run,
        room = %key,
        teams = ?teams(definition),
        scores = ?play.score.teams,
        winner = ?result.winner,
        by = result.by,
        seconds = played,
        "event room result"
    );
    let recipients = recipients(simulation, world, play, seats, present);
    tokio::spawn(pay(
        simulation.clone(),
        world,
        key,
        play.clone(),
        definition.clone(),
        result,
        recipients,
    ));
}

/// ROM-031 (Q-2684): who is paid at the result, with its nation: once per seated player still in the room, or
/// disconnected from it with its seat kept (`rejoin`); not those who gave up (ROM-023).
fn recipients(
    simulation: &Simulation,
    world: WorldId,
    play: &Play,
    seats: &[(CharId, Seat)],
    present: &[ZoneSession],
) -> Vec<(CharId, u8)> {
    seats
        .iter()
        .filter(|(character, seat)| {
            seat.event == play.event && seat.event != 0 && !play.gave_up.contains(character)
        })
        .filter(|(character, seat)| {
            present.iter().any(|player| player.char_id == *character)
                || (seat.rejoin && simulation.session_by_character(world, *character).is_none())
        })
        .map(|(character, seat)| (*character, seat.nation))
        .collect()
}

/// ROM-031: each recipient's reward from `room_event_reward`, with the event's `cost_percent`, through the room's zone:
/// one storage transaction per player, stored with the run so that it is paid once. The room may then be ended.
async fn pay(
    simulation: Arc<Simulation>,
    world: WorldId,
    key: ZoneKey,
    play: Play,
    definition: Definition,
    result: Decision,
    recipients: Vec<(CharId, u8)>,
) -> (usize, usize) {
    #[cfg(feature = "test-hooks")]
    while simulation
        .rooms(world)
        .is_some_and(|rooms| rooms.signups().plays.get(&key).is_some_and(|play| play.hold_pay))
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let mut grants = Vec::new();
    for (character, team) in recipients {
        let outcome = outcome(&definition, result.winner, team);
        let tally = play.score.tallies.get(&character).copied().unwrap_or_default();
        let reward = simulation
            .wars
            .room_event_reward(
                &simulation,
                world,
                key,
                character,
                play.event,
                outcome.name(),
                play.bracket,
                &tally,
            )
            .await;
        let cost_percent = match outcome {
            Outcome::Won => definition.cost_percent.0,
            Outcome::Lost | Outcome::Draw => definition.cost_percent.1,
        };
        let grant = RoomGrant {
            run: play.run,
            event: play.event,
            character,
            nation: team,
            reward: reward.unwrap_or_default(),
            cost_percent,
        };
        if !grant.is_empty() {
            grants.push(grant);
        }
    }
    // Q-2693: every payment is queued on a task of its own; the room may move everyone out and close meanwhile.
    let payments: Vec<_> = grants
        .into_iter()
        .map(|grant| tokio::spawn(pay_one(simulation.clone(), world, key, grant)))
        .collect();
    if let Some(rooms) = simulation.rooms(world)
        && let Some(result) = rooms
            .signups()
            .plays
            .get_mut(&key)
            .and_then(|play| play.result.as_mut())
    {
        result.paid = true;
    }
    let (mut now, mut before) = (0, 0);
    for payment in payments {
        match payment.await {
            Ok(Ok(true)) => now += 1,
            Ok(Ok(false)) => before += 1,
            Ok(Err(_)) | Err(_) => {}
        }
    }
    (now, before)
}

/// ROM-031 (Q-2693): one player's queued payment, wherever the player is now: an online player through the zone it
/// is resident in (the room, or where it went after the move out), which holds the character until the commit is back;
/// a disconnected one from storage, planned by the room's zone or, once the room has closed, by the ordinary zone. A
/// player busy for a moment (between zones, or another write on its way) is asked again; the run's guard row keeps a
/// retry from paying twice. True when paid now, false when paid before.
async fn pay_one(
    simulation: Arc<Simulation>,
    world: WorldId,
    key: ZoneKey,
    grant: RoomGrant,
) -> Result<bool, crate::war::Error> {
    let character = grant.character;
    let mut attempts = 0;
    loop {
        attempts += 1;
        let result = match simulation.session_by_character(world, character) {
            Some(session) => match session
                .resident_key()
                .and_then(|zone| simulation.zone_at(world, zone))
            {
                Some(zone) => zone.room_reward(grant.clone()).await,
                None => Err(crate::war::Error::RewardBusy),
            },
            None => match simulation
                .zone_at(world, key)
                .or_else(|| simulation.zone(world, key.zone))
            {
                Some(planner) => {
                    crate::zone::stored_room_reward(simulation.clone(), world, planner, grant.clone()).await
                }
                None => Err(crate::war::Error::RewardBusy),
            },
        };
        match result {
            Ok(paid) => {
                tracing::debug!(world, room = %key, %character, paid, "event room reward committed");
                return Ok(paid);
            }
            Err(crate::war::Error::RewardBusy) if attempts < REWARD_ATTEMPTS => {
                tokio::time::sleep(REWARD_RETRY).await;
            }
            Err(error) => {
                tracing::warn!(world, room = %key, %character, %error, "event room reward not paid");
                return Err(error);
            }
        }
    }
}

/// T-ROM-05: pays a decided room's rewards again, as a retry after a stop would: how many were paid now and how many
/// had been paid before (the run's guard rows, ROM-031).
#[cfg(feature = "test-hooks")]
pub(crate) async fn pay_again_for_test(
    simulation: &Arc<Simulation>,
    world: WorldId,
    key: ZoneKey,
) -> Option<(usize, usize)> {
    let rooms = simulation.rooms(world)?;
    let play = rooms.signups().plays.get(&key)?.clone();
    let result = play.result.clone()?;
    let definition = rooms.definition(play.event)?.clone();
    let seats = rooms.seated_in(key);
    let present = residents(simulation, world, key);
    let recipients = recipients(simulation, world, &play, &seats, &present);
    Some(
        pay(
            simulation.clone(),
            world,
            key,
            play,
            definition,
            result,
            recipients,
        )
        .await,
    )
}

/// ROM-031, ROM-041: whether the room has its result and its rewards are still being worked out (the rule asked for
/// each player) and not yet queued: ending it now would cut them off. Queued payments survive the room (Q-2693).
pub(crate) fn is_paying(simulation: &Simulation, world: WorldId, key: ZoneKey) -> bool {
    simulation.rooms(world).is_some_and(|rooms| {
        rooms
            .signups()
            .plays
            .get(&key)
            .and_then(|play| play.result.as_ref())
            .is_some_and(|result| !result.paid)
    })
}

/// ROM-032: whether the room has its result: striking stops.
pub(crate) fn is_decided(simulation: &Simulation, world: WorldId, key: ZoneKey) -> bool {
    simulation.rooms(world).is_some_and(|rooms| {
        rooms
            .signups()
            .plays
            .get(&key)
            .is_some_and(|play| play.result.is_some())
    })
}

#[cfg(test)]
mod tests {
    use super::super::seats::ReturnPlace;
    use super::super::{Registry, Settings, events};
    use super::*;

    const EVENTS: &str = "[[room_event]]\nid = 9\nname = 'event.play'\nzone = 1\nstyle = 'teams'\nnations = [1, 2]\n\
        brackets = [[1, 10]]\ndecide = ['boss', 'score', 'more_kills']\nboss = [5, 6]\nkill_score = 2\n\
        npc_score = [{ template = 1, score = 3 }, { template = 5, score = 10 }]\n\n\
        [[room_event]]\nid = 10\nname = 'event.squad'\nzone = 2\nstyle = 'squad'\nnations = [1]\n\
        brackets = [[1, 10]]\ndecide = ['cleared', 'score']\n";

    fn definitions() -> BTreeMap<u16, Definition> {
        events::load(&events::tests::profile(EVENTS))
    }

    fn seat(key: ZoneKey, event: u16, nation: u8) -> Seat {
        Seat {
            key,
            event,
            run: 7,
            nation,
            return_place: ReturnPlace {
                zone: 1,
                position: [0.0; 3],
                heading: 0.0,
            },
            rejoin: true,
            arriving: false,
        }
    }

    /// Room 1 of zone 1 playing event 9: characters 1 and 2 of nation 1, 3 of nation 2, and 4 a GM's onlooker.
    fn playing_room() -> (Registry, ZoneKey, Instant) {
        let rooms = Registry::with_events(Settings::default(), definitions(), Vec::new());
        let key = ZoneKey::new(1, 1);
        for (character, event, nation) in [(1, 9, 1), (2, 9, 1), (3, 9, 2), (4, 0, 0)] {
            rooms.set_seat(CharId(character), seat(key, event, nation));
        }
        let now = Instant::now();
        let mut play = Play::new(9, 7, 0, now);
        play.started = Some(now);
        rooms.signups().plays.insert(key, play);
        (rooms, key, now)
    }

    fn npc(template: u32, boss_left: bool, alive_left: bool) -> Victim {
        Victim::Npc {
            template,
            boss_left,
            alive_left,
        }
    }

    /// ROM-025, ROM-030 (Q-2684): a kill of a seated player of the other team by a seated player adds `kill_score` and
    /// counts for `more_kills`; a kill within the team, or by an onlooker or no one, scores nothing (the victim's death
    /// is tallied all the same); an NPC of `npc_score` adds its score to the last striker's team without counting for
    /// `more_kills`. The tallies follow.
    #[test]
    fn rom_025_only_the_other_teams_players_and_scored_npcs_count() {
        let (rooms, key, now) = playing_room();
        let id = CharId;
        assert!(!kill(&rooms, key, Some(id(1)), Victim::Player(id(3)), now));
        assert!(!kill(&rooms, key, Some(id(1)), Victim::Player(id(2)), now));
        assert!(!kill(&rooms, key, Some(id(4)), Victim::Player(id(1)), now));
        assert!(!kill(&rooms, key, None, Victim::Player(id(3)), now));
        assert!(!kill(&rooms, key, Some(id(3)), npc(1, false, true), now));
        assert!(!kill(&rooms, key, Some(id(3)), npc(2, false, true), now));
        let signups = rooms.signups();
        let score = &signups.plays[&key].score;
        assert_eq!(score.teams, BTreeMap::from([(1, 2), (2, 3)]));
        assert_eq!(score.kills, BTreeMap::from([(1, 1)]));
        let tally = |character| score.tallies.get(&id(character)).copied().unwrap_or_default();
        assert_eq!((tally(1).kills, tally(1).score, tally(1).deaths), (1, 2, 1));
        assert_eq!((tally(2).kills, tally(2).deaths), (0, 1));
        assert_eq!((tally(3).kills, tally(3).score, tally(3).deaths), (2, 3, 2));
        assert_eq!(tally(4), Tally::default());
    }

    /// ROM-030 `boss`: the last strike on the last living `boss` NPC wins at once for the striker's team; once decided,
    /// nothing more counts (ROM-032). `cleared` is for a squad only.
    #[test]
    fn rom_030_the_last_boss_decides_and_then_nothing_counts() {
        let (rooms, key, now) = playing_room();
        let id = CharId;
        assert!(
            !kill(&rooms, key, Some(id(3)), npc(5, true, true), now),
            "another boss lives"
        );
        assert!(
            !kill(&rooms, key, Some(id(3)), npc(1, false, false), now),
            "cleared is a squad's"
        );
        assert!(kill(&rooms, key, Some(id(1)), npc(6, false, true), now));
        {
            let signups = rooms.signups();
            let play = &signups.plays[&key];
            let result = play.result.as_ref().unwrap();
            assert_eq!((result.winner, result.by), (Some(1), "boss"));
            assert!(!play.scoring());
        }
        assert!(!kill(&rooms, key, Some(id(1)), Victim::Player(id(3)), now));
        assert_eq!(
            rooms.signups().plays[&key].score.teams,
            BTreeMap::from([(1, 0), (2, 13)])
        );
    }

    /// ROM-030 `cleared`: a squad wins when no NPC of its room is left alive.
    #[test]
    fn rom_030_a_squad_clears_its_room() {
        let rooms = Registry::with_events(Settings::default(), definitions(), Vec::new());
        let key = ZoneKey::new(2, 1);
        rooms.set_seat(CharId(1), seat(key, 10, 1));
        let now = Instant::now();
        let mut play = Play::new(10, 7, 0, now);
        play.started = Some(now);
        rooms.signups().plays.insert(key, play);
        assert!(!kill(&rooms, key, Some(CharId(1)), npc(1, false, true), now));
        assert!(kill(&rooms, key, None, npc(1, false, false), now));
        let signups = rooms.signups();
        let result = signups.plays[&key].result.as_ref().unwrap();
        assert_eq!((result.winner, result.by), (Some(SQUAD_WON), "cleared"));
    }

    /// ROM-030 at the end of the time: the kinds in order, each naming the strictly highest; none naming a winner is a
    /// draw for `teams` and a loss for a squad.
    #[test]
    fn rom_030_at_the_end_of_the_time_the_kinds_are_asked_in_order() {
        let events = definitions();
        let (teams, squad) = (&events[&9], &events[&10]);
        let mut score = Score {
            teams: BTreeMap::from([(1, 4), (2, 4)]),
            kills: BTreeMap::from([(1, 1), (2, 2)]),
            ..Score::default()
        };
        assert_eq!(at_time(teams, &score), (Some(2), "more_kills"));
        score.teams.insert(1, 5);
        assert_eq!(at_time(teams, &score), (Some(1), "score"));
        score.teams.insert(1, 4);
        score.kills.insert(1, 2);
        assert_eq!(at_time(teams, &score), (None, "time"));
        assert_eq!(at_time(squad, &score), (None, "time"));
        assert_eq!(outcome(teams, None, 1), Outcome::Draw);
        assert_eq!(outcome(teams, Some(1), 1), Outcome::Won);
        assert_eq!(outcome(teams, Some(1), 2), Outcome::Lost);
        assert_eq!(outcome(squad, None, 1), Outcome::Lost);
        assert_eq!(outcome(squad, Some(SQUAD_WON), 1), Outcome::Won);
    }

    /// ROM-030: the strictly highest value wins; a tie at the top names none.
    #[test]
    fn rom_030_the_strictly_highest_wins_and_a_tie_names_none() {
        assert_eq!(strictly_highest([(1, 3), (2, 5)].into_iter()), Some(2));
        assert_eq!(strictly_highest([(1, 5), (2, 3)].into_iter()), Some(1));
        assert_eq!(strictly_highest([(1, 4), (2, 4)].into_iter()), None);
        assert_eq!(strictly_highest(std::iter::empty()), None);
    }
}
