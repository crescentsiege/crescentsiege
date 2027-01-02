//! Load bots in an event room (specs/4H, engine #261): a bot signs up for an event, follows the server into its
//! room, plays there towards goals and comes back to its return place at the end; the load tool then sums up the
//! rooms played.
//!
//! **Flow** ([`EventFlow`], no I/O and no clock of its own, as the [`crate::walk::Walker`]). A bot sends
//! `RoomEventJoin` and again every `retry` while the answer is `not_open`, `dead` or `busy` (ROM-012; a sign-up
//! opened by the schedule, a GM `room start` or the rule). `RoomEventState { sign_up }` is the list; a `ZoneChange`
//! while on it is the move into the room (ROM-014); `playing` starts play (ROM-020), `decided` is the result
//! (ROM-030), and a `ZoneChange` after it (or any `ZoneChange` in the room) is the move back (ROM-032). The event is
//! over for the bot at `RoomEventState { none, ok }` after that move (Q-2685). `none` with `full` or `too_few` while
//! on the list leaves it out (ROM-013); `failed` ends it (ROM-006). The flow keeps the bot's record of the room:
//! outcome, scores, kills, deaths, corrections, corrections on walkable NPCs, stuck spells, whether it came back to
//! where it stood, and the players it saw there (the summary groups bots into rooms by them).
//!
//! **Goals** ([`Goals`]). In a room a bot goes for an objective first or for the nearest enemy first, by its
//! [`Role`]: [`role`] gives the caller's share of the bots (`--event-objective`) the objective role, spread evenly over
//! the bot numbers. Objectives are the event's `boss` templates, then its `npc_score` templates (ROM-010), as the
//! release's profile has them, and any the caller adds. Enemies are players of another nation (`teams`) and monsters.
//! Each comes from what the server sends (entities in view, their `dead` bit), so NPCs that a stage makes appear
//! (ROM-024) are goals as soon as they are in view. A stage's `cleared` list is not yet read; with `decide = cleared`
//! every monster is an enemy anyway.
//!
//! **Stuck** ([`EventFlow::watch`]). During play a living bot that neither moves [`STUCK_DISTANCE`] nor lands a strike
//! for `stuck` counts a stuck spell; the load tool then makes it pick a new goal.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use cs_profile::{Profile, ProfileValue};
use cs_proto::{
    ClientMessage, EntityId, EntityKind, RoomEventJoin, RoomEventPhase, RoomEventState, ServerMessage,
    WkcCode,
};

use crate::load;
use crate::walk::Seen;

/// A bot that moves less than this in `stuck` and lands no strike is stuck.
pub const STUCK_DISTANCE: f32 = 2.0;
/// `RoomEventState.winner` of a squad that won (specs/32).
pub const SQUAD_WON: u8 = 255;
/// How near its return place a bot must come back (ROM-032: to the place itself; the bot knew its own place up to a
/// report or two of its walk when the move came).
pub const RETURN_TOLERANCE: f32 = 2.0;

/// ROM-010 `style`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Teams,
    Squad,
}

/// What a bot needs of an event definition (ROM-010), read from the release's profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventInfo {
    pub id: u16,
    pub zone: u16,
    pub style: Style,
    pub nations: Vec<u8>,
    pub boss: Vec<u32>,
    /// `npc_score` as (template, score).
    pub score: Vec<(u32, u16)>,
    pub decide: Vec<String>,
}

fn int(fields: &BTreeMap<String, ProfileValue>, name: &str) -> Option<i64> {
    match fields.get(name) {
        Some(ProfileValue::Int(value)) => Some(*value),
        _ => None,
    }
}

fn numbers<T: TryFrom<i64>>(fields: &BTreeMap<String, ProfileValue>, name: &str) -> Vec<T> {
    match fields.get(name) {
        Some(ProfileValue::List(values)) => values
            .iter()
            .filter_map(|value| match value {
                ProfileValue::Int(value) => T::try_from(*value).ok(),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The `[[room_event]]` rows of `profile` (ROM-010) a bot reads, by ID; rows it cannot read are left out.
pub fn read_events(profile: &Profile) -> BTreeMap<u16, EventInfo> {
    let Some(ProfileValue::List(rows)) = profile.get(cs_profile::engine::room_events::EVENTS) else {
        return BTreeMap::new();
    };
    rows.iter()
        .filter_map(|row| {
            let ProfileValue::Record(fields) = row else {
                return None;
            };
            let style = match fields.get("style") {
                Some(ProfileValue::Str(style)) if style == "teams" => Style::Teams,
                Some(ProfileValue::Str(style)) if style == "squad" => Style::Squad,
                _ => return None,
            };
            let score = match fields.get("npc_score") {
                Some(ProfileValue::List(rows)) => rows
                    .iter()
                    .filter_map(|row| match row {
                        ProfileValue::Record(row) => Some((
                            u32::try_from(int(row, "template")?).ok()?,
                            u16::try_from(int(row, "score")?).ok()?,
                        )),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let decide = match fields.get("decide") {
                Some(ProfileValue::List(values)) => values
                    .iter()
                    .filter_map(|value| match value {
                        ProfileValue::Str(kind) => Some(kind.clone()),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            Some(EventInfo {
                id: u16::try_from(int(fields, "id")?).ok()?,
                zone: u16::try_from(int(fields, "zone")?).ok()?,
                style,
                nations: numbers(fields, "nations"),
                boss: numbers(fields, "boss"),
                score,
                decide,
            })
        })
        .map(|info| (info.id, info))
        .collect()
}

/// The event settings of a load run (`--event` and its options).
#[derive(Debug, Clone, PartialEq)]
pub struct EventPlan {
    pub event: u16,
    /// The percent of the bots that go for an objective first (`--event-objective`).
    pub objective_percent: u8,
    /// Objective templates besides the event's own (`--event-boss`, `--event-score`).
    pub boss: Vec<u32>,
    pub score: Vec<u32>,
    /// The style when the release does not give it (`--event-style`); the release's wins.
    pub style: Option<Style>,
    /// The time between joins while the sign-up is not open (`--event-retry`).
    pub retry: Duration,
    /// The half side of the walk area around the room's arrival (`--event-area`).
    pub area: f32,
    /// How long a playing bot may go without moving or striking before it counts as stuck (`--event-stuck`).
    pub stuck: Duration,
    /// The run fails when more than this percent of the bots were left out of the rooms (`--max-left-out`, Q-2699).
    pub max_left_out: u8,
}

impl Default for EventPlan {
    fn default() -> Self {
        Self {
            event: 0,
            objective_percent: 50,
            boss: Vec::new(),
            score: Vec::new(),
            style: None,
            retry: Duration::from_secs(5),
            area: 80.0,
            stuck: Duration::from_secs(45),
            max_left_out: 25,
        }
    }
}

/// What a bot goes for first in a room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The boss, else a score object, else the nearest enemy.
    Objective,
    /// The nearest enemy, else an objective.
    Fighter,
}

/// Bot `index`'s role for a share of `percent` objective bots: of any run of bots the share is as even as whole bots
/// allow (bot i goes for the objective when ⌊(i + 1)·p / 100⌋ > ⌊i·p / 100⌋).
pub fn role(index: usize, percent: u8) -> Role {
    let percent = usize::from(percent.min(100));
    if (index + 1) * percent / 100 > index * percent / 100 {
        Role::Objective
    } else {
        Role::Fighter
    }
}

/// A room's goals for one bot (see the module documentation).
#[derive(Debug, Clone, PartialEq)]
pub struct Goals {
    pub role: Role,
    pub style: Style,
    pub nation: u8,
    pub boss: BTreeSet<u32>,
    /// Score object templates and their score.
    pub score: BTreeMap<u32, u16>,
}

impl Goals {
    /// Bot `index`'s goals in a room of `plan`'s event, with the release's definition of it when there is one.
    pub fn new(index: usize, nation: u8, plan: &EventPlan, info: Option<&EventInfo>) -> Self {
        let mut boss: BTreeSet<u32> = plan.boss.iter().copied().collect();
        let mut score: BTreeMap<u32, u16> = plan.score.iter().map(|&template| (template, 1)).collect();
        if let Some(info) = info {
            boss.extend(&info.boss);
            score.extend(info.score.iter().copied());
        }
        Self {
            role: role(index, plan.objective_percent),
            style: info.map(|info| info.style).or(plan.style).unwrap_or(Style::Teams),
            nation,
            boss,
            score,
        }
    }

    /// A boss or score object (ROM-030, ROM-025).
    pub fn is_objective(&self, seen: &Seen) -> bool {
        seen.kind != EntityKind::Player
            && (self.boss.contains(&seen.template) || self.score.contains_key(&seen.template))
    }

    /// A player of another nation (a `squad` has none), or a monster.
    pub fn is_enemy(&self, seen: &Seen) -> bool {
        match seen.kind {
            EntityKind::Player => self.style == Style::Teams && seen.nation != self.nation,
            EntityKind::Monster => true,
            _ => false,
        }
    }

    /// Whether the bot strikes `seen` in the room.
    pub fn wants(&self, seen: &Seen) -> bool {
        !seen.dead && (self.is_objective(seen) || self.is_enemy(seen))
    }

    /// How much the bot wants `seen` by its role (0: not at all): a goal of a higher rank that comes into view is
    /// gone for instead of the one it strikes.
    pub fn rank(&self, seen: &Seen) -> u8 {
        if !self.wants(seen) {
            return 0;
        }
        let player = seen.kind == EntityKind::Player;
        let boss = !player && self.boss.contains(&seen.template);
        let score = !player && self.score.contains_key(&seen.template);
        match (self.role, player, boss, score) {
            (Role::Objective, _, true, _) => 4,
            (Role::Objective, _, _, true) => 3,
            (Role::Objective, true, _, _) => 2,
            (Role::Fighter, true, _, _) => 4,
            (Role::Fighter, _, true, _) => 3,
            (Role::Fighter, _, _, true) => 2,
            _ => 1,
        }
    }

    /// The goal among `seen` for a bot at `here`: by role, the nearest boss, then the score object of the highest
    /// score (nearest among equals), then the nearest enemy player, then the nearest monster; a fighter takes enemy
    /// players first.
    pub fn choose<'a>(
        &self,
        here: [f32; 3],
        seen: impl Iterator<Item = (EntityId, &'a Seen)> + Clone,
    ) -> Option<EntityId> {
        let live = seen.filter(|(_, seen)| self.wants(seen));
        let nearest = |pick: &dyn Fn(&Seen) -> bool| {
            load::nearest(
                here,
                live.clone()
                    .filter(|(_, seen)| pick(seen))
                    .map(|(id, seen)| (id, seen.position)),
            )
            .map(|(id, _)| id)
        };
        let boss = || nearest(&|seen| seen.kind != EntityKind::Player && self.boss.contains(&seen.template));
        let score = || {
            let best = live
                .clone()
                .filter(|(_, seen)| seen.kind != EntityKind::Player)
                .filter_map(|(_, seen)| self.score.get(&seen.template))
                .max()
                .copied()?;
            nearest(&|seen| seen.kind != EntityKind::Player && self.score.get(&seen.template) == Some(&best))
        };
        let players = || nearest(&|seen| seen.kind == EntityKind::Player);
        let monsters = || nearest(&|seen| seen.kind == EntityKind::Monster);
        match self.role {
            Role::Objective => boss().or_else(score).or_else(players).or_else(monsters),
            Role::Fighter => players().or_else(boss).or_else(score).or_else(monsters),
        }
    }
}

/// Where a bot is in the event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Sending `RoomEventJoin` until it is on the list.
    Joining,
    /// On the sign-up list.
    SignedUp,
    /// Moving into the room (between the `ZoneChange` and play).
    MovingIn,
    Playing,
    /// The result is in; waiting for the move back.
    Decided,
    /// Moved back; waiting for `RoomEventState { none, ok }`.
    MovingOut,
    /// Back at its return place with the event over (Q-2685).
    Returned,
    /// Refused joining with a code that joining again does not change.
    Refused(WkcCode),
    /// On the list but given no place (ROM-013 `full`, `too_few`), or dropped at the move (ROM-014).
    LeftOut(WkcCode),
    /// The room failed (ROM-006).
    Failed,
}

impl Stage {
    pub fn in_room(self) -> bool {
        matches!(self, Self::MovingIn | Self::Playing | Self::Decided)
    }

    /// The event is over for the bot.
    pub fn over(self) -> bool {
        matches!(
            self,
            Self::Returned | Self::Refused(_) | Self::LeftOut(_) | Self::Failed
        )
    }
}

/// How a room ended for a bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Won,
    Lost,
    Draw,
    /// No result reached the bot.
    None,
}

/// What the walker should do after a message the flow took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    /// The coming zone change is the move into the room: play there towards the goals.
    EnterRoom,
    /// The coming zone change is the move back.
    LeaveRoom,
    /// The result is in: stop striking (ROM-032).
    Hold,
    /// The event is over for the bot.
    Over,
}

/// One bot's record of the event (see the module documentation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomRecord {
    pub name: String,
    pub nation: u8,
    pub style: Style,
    pub stage: Stage,
    pub joins: u32,
    pub moved_in: bool,
    pub played: bool,
    pub decided: bool,
    pub winner: Option<u8>,
    pub scores: Vec<(u8, i32)>,
    pub outcome: Outcome,
    pub kills: u64,
    pub deaths: u64,
    pub corrections: u64,
    /// Corrections within a walkable NPC's circle (ZON-105).
    pub surface_corrections: u64,
    pub stuck: u64,
    /// Back where it stood when it moved in (ROM-032).
    pub at_return_place: bool,
    /// The players it saw in the room, itself included.
    pub mates: BTreeSet<String>,
}

impl RoomRecord {
    fn new(name: &str, nation: u8, style: Style) -> Self {
        Self {
            name: name.to_owned(),
            nation,
            style,
            stage: Stage::Joining,
            joins: 0,
            moved_in: false,
            played: false,
            decided: false,
            winner: None,
            scores: Vec::new(),
            outcome: Outcome::None,
            kills: 0,
            deaths: 0,
            corrections: 0,
            surface_corrections: 0,
            stuck: 0,
            at_return_place: false,
            mates: BTreeSet::from([name.to_owned()]),
        }
    }

    /// The outcome for a bot of `nation` with `winner` (ROM-030): a draw for `teams` and a loss for a `squad` with
    /// none.
    pub fn outcome_of(style: Style, nation: u8, winner: Option<u8>) -> Outcome {
        match (style, winner) {
            (Style::Teams, None) => Outcome::Draw,
            (Style::Squad, None) => Outcome::Lost,
            (Style::Squad, Some(SQUAD_WON)) => Outcome::Won,
            (_, Some(winner)) if winner == nation => Outcome::Won,
            (_, Some(_)) => Outcome::Lost,
        }
    }
}

/// One bot's way through an event (see the module documentation).
#[derive(Debug, Clone)]
pub struct EventFlow {
    event: u16,
    retry: Duration,
    stuck_after: Duration,
    next_join: Option<Duration>,
    /// Where the bot stood when the move in came.
    return_place: Option<(u16, [f32; 3])>,
    /// Stuck watch: where and when the bot last made progress, and its strikes then.
    anchor: Option<([f32; 3], Duration, u64)>,
    stuck_now: bool,
    pub record: RoomRecord,
    out: Vec<ClientMessage>,
    log: Vec<String>,
}

impl EventFlow {
    /// A bot `name` of `nation` that joins `plan`'s event from `now` on.
    pub fn new(plan: &EventPlan, style: Style, name: &str, nation: u8, now: Duration) -> Self {
        Self {
            event: plan.event,
            retry: plan.retry,
            stuck_after: plan.stuck,
            next_join: Some(now),
            return_place: None,
            anchor: None,
            stuck_now: false,
            record: RoomRecord::new(name, nation, style),
            out: Vec::new(),
            log: Vec::new(),
        }
    }

    pub fn stage(&self) -> Stage {
        self.record.stage
    }

    /// The messages queued since the last call.
    pub fn take_messages(&mut self) -> Vec<ClientMessage> {
        std::mem::take(&mut self.out)
    }

    /// The log lines since the last call.
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }

    fn set(&mut self, stage: Stage) {
        if self.record.stage != stage {
            self.log.push(format!("event {}: {:?}", self.event, stage));
        }
        self.record.stage = stage;
    }

    /// Joins when a join is due.
    pub fn act(&mut self, now: Duration) {
        if self.record.stage == Stage::Joining && self.next_join.is_some_and(|at| now >= at) {
            self.out.push(ClientMessage::RoomEventJoin(RoomEventJoin {
                event: self.event,
                join: true,
            }));
            self.record.joins += 1;
            // Answered at once (ROM-042); the retry only matters when the answer says to try again.
            self.next_join = None;
        }
    }

    /// Takes a message before the walker does. A `ZoneChange` needs [`Self::zone_change`] instead.
    pub fn apply(&mut self, message: &ServerMessage, now: Duration) -> Option<Cue> {
        match message {
            ServerMessage::RoomEventState(state) if state.event == self.event => self.state(state, now),
            ServerMessage::EntitySpawn(spawn)
                if spawn.kind == EntityKind::Player && self.record.stage.in_room() =>
            {
                self.record.mates.insert(spawn.name.clone());
                None
            }
            _ => None,
        }
    }

    fn state(&mut self, state: &RoomEventState, now: Duration) -> Option<Cue> {
        let stage = self.record.stage;
        match state.phase {
            RoomEventPhase::SignUp if state.code == WkcCode::Ok => {
                if stage == Stage::Joining {
                    self.set(Stage::SignedUp);
                }
                None
            }
            RoomEventPhase::SignUp => None,
            RoomEventPhase::Playing => {
                if matches!(stage, Stage::MovingIn | Stage::Playing) {
                    self.record.played = true;
                    self.record.scores = scores(state);
                    self.set(Stage::Playing);
                }
                None
            }
            RoomEventPhase::Decided => {
                if stage.in_room() {
                    self.record.decided = true;
                    self.record.winner = state.winner;
                    self.record.scores = scores(state);
                    self.record.outcome =
                        RoomRecord::outcome_of(self.record.style, self.record.nation, state.winner);
                    self.set(Stage::Decided);
                    return Some(Cue::Hold);
                }
                None
            }
            RoomEventPhase::None => match (stage, state.code) {
                (Stage::Joining, WkcCode::NotOpen | WkcCode::Dead | WkcCode::Busy) => {
                    self.next_join = Some(now + self.retry);
                    None
                }
                (Stage::Joining, WkcCode::Already) => {
                    self.set(Stage::SignedUp);
                    None
                }
                (Stage::Joining, code) => {
                    self.set(Stage::Refused(code));
                    Some(Cue::Over)
                }
                (Stage::SignedUp, WkcCode::Ok) => {
                    // Taken off the list (it left the bracket, say): join again.
                    self.set(Stage::Joining);
                    self.next_join = Some(now + self.retry);
                    None
                }
                (Stage::SignedUp, code) => {
                    self.set(Stage::LeftOut(code));
                    Some(Cue::Over)
                }
                (Stage::MovingOut, WkcCode::Ok) => {
                    self.set(Stage::Returned);
                    Some(Cue::Over)
                }
                (Stage::MovingIn | Stage::Playing | Stage::Decided | Stage::MovingOut, WkcCode::Failed) => {
                    self.set(Stage::Failed);
                    Some(Cue::Over)
                }
                (Stage::MovingIn | Stage::Playing | Stage::Decided, WkcCode::Ok) => {
                    // Over while still in the room: it is back once its move arrives.
                    self.set(Stage::MovingOut);
                    None
                }
                _ => None,
            },
        }
    }

    /// A `ZoneChange` to `to` came while the bot stood at `here`: the move into the room while on the list, the move
    /// back from the room.
    pub fn zone_change(&mut self, here: (u16, [f32; 3]), to: (u16, [f32; 3])) -> Option<Cue> {
        match self.record.stage {
            Stage::SignedUp => {
                self.return_place = Some(here);
                self.record.moved_in = true;
                self.set(Stage::MovingIn);
                Some(Cue::EnterRoom)
            }
            Stage::MovingIn | Stage::Playing | Stage::Decided => {
                self.record.at_return_place = self.return_place.is_some_and(|(zone, place)| {
                    zone == to.0
                        && load::distance([place[0], 0.0, place[2]], [to.1[0], 0.0, to.1[2]])
                            <= RETURN_TOLERANCE
                });
                self.set(Stage::MovingOut);
                Some(Cue::LeaveRoom)
            }
            _ => None,
        }
    }

    /// Adds what the walker counted while the bot was in the room.
    pub fn count(&mut self, kills: u64, deaths: u64, corrections: u64, surface_corrections: u64) {
        if self.record.stage.in_room() {
            self.record.kills += kills;
            self.record.deaths += deaths;
            self.record.corrections += corrections;
            self.record.surface_corrections += surface_corrections;
        }
    }

    /// The stuck watch at `now`, with the bot at `position`, its own strikes so far and whether it is dead: true when
    /// it has just become stuck (see the module documentation).
    pub fn watch(&mut self, now: Duration, position: [f32; 3], strikes: u64, dead: bool) -> bool {
        if self.record.stage != Stage::Playing || dead {
            self.anchor = None;
            self.stuck_now = false;
            return false;
        }
        match self.anchor {
            Some((at, _, struck)) if load::distance(at, position) < STUCK_DISTANCE && strikes <= struck => {
                let since = self.anchor.map_or(now, |(_, since, _)| since);
                if !self.stuck_now && now.saturating_sub(since) >= self.stuck_after {
                    self.stuck_now = true;
                    self.record.stuck += 1;
                    let [x, _, z] = position;
                    self.log.push(format!(
                        "event {}: stuck at ({x:.1}, {z:.1}) for {:?}",
                        self.event, self.stuck_after
                    ));
                    return true;
                }
                false
            }
            _ => {
                self.anchor = Some((position, now, strikes));
                self.stuck_now = false;
                false
            }
        }
    }
}

fn scores(state: &RoomEventState) -> Vec<(u8, i32)> {
    state
        .scores
        .iter()
        .map(|score| (score.nation, score.score))
        .collect()
}

/// One room as the bots of a process saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomSummary {
    /// This process's bots in it.
    pub bots: Vec<String>,
    /// Every player they saw there.
    pub players: usize,
    pub winner: Option<u8>,
    pub decided: bool,
    pub scores: Vec<(u8, i32)>,
    pub kills: u64,
    pub deaths: u64,
    pub corrections: u64,
    pub surface_corrections: u64,
    pub stuck: u64,
    /// Of its bots, those back at their return place with the event over.
    pub returned: usize,
}

/// The end-of-run summary of a process's bots (engine #261 item 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventSummary {
    pub event: u16,
    pub bots: usize,
    pub signed_up: usize,
    pub moved_in: usize,
    pub returned: usize,
    /// Moved in but not back at the place they stood, or never told the event was over.
    pub not_returned: Vec<String>,
    /// Still joining or on the list at the end.
    pub waiting: Vec<String>,
    pub refused: BTreeMap<String, usize>,
    pub left_out: BTreeMap<String, usize>,
    pub failed: usize,
    pub rooms: Vec<RoomSummary>,
    pub kills: u64,
    pub deaths: u64,
    pub corrections: u64,
    pub surface_corrections: u64,
    pub stuck: u64,
    /// Rooms won per nation (255: a squad), drawn, and squads lost.
    pub wins: BTreeMap<u8, usize>,
    pub draws: usize,
    pub squads_lost: usize,
}

impl EventSummary {
    /// Sums up `records` (one per bot; bots that never entered the world have none): bots are in one room when they
    /// saw a player in common there.
    pub fn new(event: u16, bots: usize, records: &[RoomRecord]) -> Self {
        let mut summary = Self {
            event,
            bots,
            signed_up: 0,
            moved_in: 0,
            returned: 0,
            not_returned: Vec::new(),
            waiting: Vec::new(),
            refused: BTreeMap::new(),
            left_out: BTreeMap::new(),
            failed: 0,
            rooms: Vec::new(),
            kills: 0,
            deaths: 0,
            corrections: 0,
            surface_corrections: 0,
            stuck: 0,
            wins: BTreeMap::new(),
            draws: 0,
            squads_lost: 0,
        };
        for record in records {
            match record.stage {
                Stage::Joining => summary.waiting.push(record.name.clone()),
                Stage::SignedUp => {
                    summary.signed_up += 1;
                    summary.waiting.push(record.name.clone());
                }
                Stage::Refused(code) => *summary.refused.entry(format!("{code:?}")).or_default() += 1,
                Stage::LeftOut(code) => {
                    summary.signed_up += 1;
                    *summary.left_out.entry(format!("{code:?}")).or_default() += 1;
                }
                Stage::Failed => {
                    summary.signed_up += 1;
                    summary.failed += 1;
                }
                _ => summary.signed_up += 1,
            }
            if record.moved_in {
                summary.moved_in += 1;
                if record.stage == Stage::Returned && record.at_return_place {
                    summary.returned += 1;
                } else if record.stage != Stage::Failed {
                    summary.not_returned.push(record.name.clone());
                }
            }
            summary.kills += record.kills;
            summary.deaths += record.deaths;
            summary.corrections += record.corrections;
            summary.surface_corrections += record.surface_corrections;
            summary.stuck += record.stuck;
        }
        summary.rooms = rooms(records);
        for room in &summary.rooms {
            match (room.decided, room.winner) {
                (false, _) => {}
                (true, Some(winner)) => *summary.wins.entry(winner).or_default() += 1,
                (true, None) => {
                    if records
                        .iter()
                        .find(|record| room.bots.contains(&record.name))
                        .is_some_and(|record| record.style == Style::Squad)
                    {
                        summary.squads_lost += 1;
                    } else {
                        summary.draws += 1;
                    }
                }
            }
        }
        summary
    }

    /// Bots that did not make it from sign-up back to their return place: not returned, still waiting, refused, or in
    /// a room that failed. Bots left out of a full event are not counted.
    pub fn failures(&self) -> usize {
        self.not_returned.len() + self.waiting.len() + self.refused.values().sum::<usize>() + self.failed
    }

    /// The bots left out of the rooms (ROM-013 `full`, `too_few`; ROM-014's drops): not failures, but counted.
    pub fn left_out_count(&self) -> usize {
        self.left_out.values().sum()
    }

    /// Whether more than `percent` of the bots were left out (Q-2699): a run where most bots got no room proves
    /// little.
    pub fn too_many_left_out(&self, percent: u8) -> bool {
        self.left_out_count() * 100 > usize::from(percent) * self.bots
    }

    /// Passed: every bot that moved in is back at its place, no bot was stuck, no room went without a result, no
    /// correction came on a walkable NPC, at most `max_failures` bots failed and at most `max_left_out` percent of
    /// the bots were left out (Q-2699).
    pub fn passed(&self, max_failures: usize, max_left_out: u8) -> bool {
        self.moved_in > 0
            && self.failures() <= max_failures
            && !self.too_many_left_out(max_left_out)
            && self.stuck == 0
            && self.surface_corrections == 0
            && self.rooms.iter().all(|room| room.decided)
    }

    /// The summary as printed lines.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![
            format!(
                "event {}: {} bots, {} signed up, {} moved in, {} back at their return place, {} left out",
                self.event,
                self.bots,
                self.signed_up,
                self.moved_in,
                self.returned,
                self.left_out_count()
            ),
            format!(
                "event {}: rooms played {}; winners {}; draws {}; squads lost {}",
                self.event,
                self.rooms.len(),
                if self.wins.is_empty() {
                    "none".to_owned()
                } else {
                    self.wins
                        .iter()
                        .map(|(winner, rooms)| match *winner {
                            SQUAD_WON => format!("squad {rooms}"),
                            nation => format!("nation {nation} {rooms}"),
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                },
                self.draws,
                self.squads_lost
            ),
            format!(
                "event {}: kills {} deaths {} corrections {} (on walkable NPCs {}) stuck {}",
                self.event, self.kills, self.deaths, self.corrections, self.surface_corrections, self.stuck
            ),
        ];
        for (index, room) in self.rooms.iter().enumerate() {
            let scores: Vec<String> = room
                .scores
                .iter()
                .map(|(nation, score)| format!("{nation}:{score}"))
                .collect();
            lines.push(format!(
                "  room {}: bots {} ({}), players seen {}, {}, scores {}, kills {} deaths {} corrections {} (on \
                 walkable NPCs {}) stuck {}, back {}/{}",
                index + 1,
                room.bots.len(),
                span(&room.bots),
                room.players,
                match (room.decided, room.winner) {
                    (false, _) => "no result".to_owned(),
                    (true, Some(SQUAD_WON)) => "squad won".to_owned(),
                    (true, Some(nation)) => format!("nation {nation} won"),
                    (true, None) => "no winner".to_owned(),
                },
                if scores.is_empty() {
                    "none".to_owned()
                } else {
                    scores.join(" ")
                },
                room.kills,
                room.deaths,
                room.corrections,
                room.surface_corrections,
                room.stuck,
                room.returned,
                room.bots.len()
            ));
        }
        for (label, names) in [
            ("not back at their return place", &self.not_returned),
            ("still waiting", &self.waiting),
        ] {
            if !names.is_empty() {
                lines.push(format!("event {}: {label}: {}", self.event, names.join(", ")));
            }
        }
        for (label, codes) in [("refused", &self.refused), ("left out", &self.left_out)] {
            for (code, count) in codes {
                lines.push(format!("event {}: {label} {code}: {count}", self.event));
            }
        }
        if self.failed > 0 {
            lines.push(format!(
                "event {}: rooms failed for {} bots",
                self.event, self.failed
            ));
        }
        lines
    }
}

/// `first..last` of sorted names, or the one name.
fn span(names: &[String]) -> String {
    match (names.first(), names.last()) {
        (Some(first), Some(last)) if first != last => format!("{first}..{last}"),
        (Some(first), _) => first.clone(),
        _ => String::new(),
    }
}

/// The rooms of the records of bots that moved in: bots that saw a player in common are in one room.
fn rooms(records: &[RoomRecord]) -> Vec<RoomSummary> {
    let moved: Vec<&RoomRecord> = records.iter().filter(|record| record.moved_in).collect();
    // Union-find over the records, joined through the names they saw.
    let mut parent: Vec<usize> = (0..moved.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while let Some(&up) = parent.get(i) {
            if up == i {
                break;
            }
            let grand = parent.get(up).copied().unwrap_or(up);
            if let Some(slot) = parent.get_mut(i) {
                *slot = grand;
            }
            i = up;
        }
        i
    }
    let mut owner: BTreeMap<&str, usize> = BTreeMap::new();
    for (index, record) in moved.iter().enumerate() {
        for name in &record.mates {
            match owner.get(name.as_str()) {
                Some(&other) => {
                    let (a, b) = (root(&mut parent, index), root(&mut parent, other));
                    if let Some(slot) = parent.get_mut(a) {
                        *slot = b;
                    }
                }
                None => {
                    owner.insert(name, index);
                }
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<&RoomRecord>> = BTreeMap::new();
    for (index, record) in moved.iter().enumerate() {
        groups.entry(root(&mut parent, index)).or_default().push(record);
    }
    let mut rooms: Vec<RoomSummary> = groups
        .into_values()
        .map(|records| {
            let mut bots: Vec<String> = records.iter().map(|record| record.name.clone()).collect();
            bots.sort();
            let players: BTreeSet<&String> = records.iter().flat_map(|record| &record.mates).collect();
            // The result as most of its bots heard it, the longest score list among those.
            let decided = records.iter().find(|record| record.decided);
            RoomSummary {
                bots,
                players: players.len(),
                winner: decided.and_then(|record| record.winner),
                decided: decided.is_some(),
                scores: decided
                    .or_else(|| records.iter().max_by_key(|record| record.scores.len()))
                    .map(|record| record.scores.clone())
                    .unwrap_or_default(),
                kills: records.iter().map(|record| record.kills).sum(),
                deaths: records.iter().map(|record| record.deaths).sum(),
                corrections: records.iter().map(|record| record.corrections).sum(),
                surface_corrections: records.iter().map(|record| record.surface_corrections).sum(),
                stuck: records.iter().map(|record| record.stuck).sum(),
                returned: records
                    .iter()
                    .filter(|record| record.stage == Stage::Returned && record.at_return_place)
                    .count(),
            }
        })
        .collect();
    rooms.sort_by(|a, b| a.bots.cmp(&b.bots));
    rooms
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use cs_proto::NationScore;

    use super::*;

    fn seen(kind: EntityKind, template: u32, nation: u8, x: f32) -> Seen {
        Seen {
            kind,
            template,
            nation,
            position: [x, 0.0, 0.0],
            dead: false,
            radius: None,
        }
    }

    fn plan() -> EventPlan {
        EventPlan {
            event: 4,
            ..EventPlan::default()
        }
    }

    fn info(style: Style) -> EventInfo {
        EventInfo {
            id: 4,
            zone: 1,
            style,
            nations: vec![1, 2],
            boss: vec![50],
            score: vec![(60, 3), (61, 5)],
            decide: vec!["boss".to_owned()],
        }
    }

    /// Engine #261: the objective share is spread evenly over the bot numbers, as exactly as whole bots allow.
    #[test]
    fn rom_030_the_objective_share_is_spread_evenly_over_the_bots() {
        let count = |percent, bots: usize| {
            (0..bots)
                .filter(|&index| role(index, percent) == Role::Objective)
                .count()
        };
        assert_eq!(count(50, 16), 8);
        assert_eq!(count(25, 16), 4);
        assert_eq!(count(0, 16), 0);
        assert_eq!(count(100, 16), 16);
        assert_eq!(count(30, 10), 3);
        // Spread, not bunched: of the first four bots at 50 %, two.
        assert_eq!(count(50, 4), 2);
        assert_eq!(role(1, 50), Role::Objective);
        assert_eq!(role(0, 50), Role::Fighter);
    }

    /// ROM-025, ROM-030: an objective bot goes for the boss, then the best score object, then enemy players, then
    /// monsters; a fighter for the nearest enemy player first; dead ones, own nation and NPCs are never goals; a
    /// squad has no enemy players.
    #[test]
    fn rom_030_goals_by_role_boss_score_enemy_then_monster() {
        let mut view = BTreeMap::new();
        view.insert(1, seen(EntityKind::Player, 0, 2, 5.0));
        view.insert(2, seen(EntityKind::Player, 0, 1, 1.0));
        view.insert(3, seen(EntityKind::Monster, 50, 0, 40.0));
        view.insert(4, seen(EntityKind::Monster, 60, 0, 10.0));
        view.insert(5, seen(EntityKind::Npc, 61, 0, 30.0));
        view.insert(6, seen(EntityKind::Monster, 9, 0, 2.0));
        view.insert(7, seen(EntityKind::Npc, 9, 0, 0.5));
        let goals = |index, style, view: &BTreeMap<EntityId, Seen>| {
            let goals = Goals::new(index, 1, &plan(), Some(&info(style)));
            goals.choose([0.0; 3], view.iter().map(|(&id, seen)| (id, seen)))
        };
        // Bot 1 of 50 % is an objective bot, bot 0 a fighter.
        assert_eq!(
            goals(1, Style::Teams, &view),
            Some(3),
            "the boss, though farthest"
        );
        assert_eq!(goals(0, Style::Teams, &view), Some(1), "the enemy player");
        view.get_mut(&3).unwrap().dead = true;
        assert_eq!(
            goals(1, Style::Teams, &view),
            Some(5),
            "the score object worth most"
        );
        view.remove(&5);
        assert_eq!(goals(1, Style::Teams, &view), Some(4));
        view.remove(&4);
        assert_eq!(goals(1, Style::Teams, &view), Some(1), "then the enemy player");
        assert_eq!(
            goals(1, Style::Squad, &view),
            Some(6),
            "a squad: no enemy players, the monster"
        );
        view.remove(&1);
        assert_eq!(
            goals(0, Style::Teams, &view),
            Some(6),
            "a fighter with no enemy player in view"
        );
        view.remove(&6);
        assert_eq!(
            goals(0, Style::Teams, &view),
            None,
            "an NPC and its own nation are no goals"
        );
        // Ranks follow the order of choice.
        let objective = Goals::new(1, 1, &plan(), Some(&info(Style::Teams)));
        let fighter = Goals::new(0, 1, &plan(), Some(&info(Style::Teams)));
        let boss = seen(EntityKind::Monster, 50, 0, 1.0);
        let enemy = seen(EntityKind::Player, 0, 2, 1.0);
        let monster = seen(EntityKind::Monster, 9, 0, 1.0);
        assert!(
            objective.rank(&boss) > objective.rank(&enemy)
                && objective.rank(&enemy) > objective.rank(&monster)
        );
        assert!(fighter.rank(&enemy) > fighter.rank(&boss) && fighter.rank(&boss) > fighter.rank(&monster));
        assert_eq!(fighter.rank(&seen(EntityKind::Player, 0, 1, 1.0)), 0);
        // The caller's own objective templates count as well.
        let mut extra = plan();
        extra.boss.push(9);
        let goals = Goals::new(1, 1, &extra, None);
        assert_eq!(goals.style, Style::Teams);
        assert_eq!(
            goals.choose([0.0; 3], view.iter().map(|(&id, seen)| (id, seen))),
            Some(7)
        );
    }

    fn state(phase: RoomEventPhase, code: WkcCode) -> ServerMessage {
        ServerMessage::RoomEventState(RoomEventState {
            event: 4,
            phase,
            code,
            joined: 1,
            scores: vec![
                NationScore { nation: 1, score: 2 },
                NationScore { nation: 2, score: 3 },
            ],
            winner: (phase == RoomEventPhase::Decided).then_some(2),
            seconds: Some(5),
        })
    }

    fn joins(flow: &mut EventFlow) -> usize {
        flow.take_messages()
            .iter()
            .filter(|message| matches!(message, ClientMessage::RoomEventJoin(join) if join.event == 4 && join.join))
            .count()
    }

    /// ROM-012 to ROM-032, Q-2685: a bot joins again every retry while the sign-up is not open, is on the list, moves
    /// in, plays, holds at the result, moves back to where it stood and is done at `none, ok`; its record has the
    /// outcome and scores and what it counted in the room only.
    #[test]
    fn rom_012_to_rom_032_a_bot_follows_the_event_from_sign_up_back_to_its_place() {
        let s = Duration::from_secs;
        let mut flow = EventFlow::new(&plan(), Style::Teams, "Load001", 1, s(0));
        flow.act(s(0));
        assert_eq!(joins(&mut flow), 1);
        flow.act(s(1));
        assert_eq!(joins(&mut flow), 0, "one join until its answer");
        assert_eq!(
            flow.apply(&state(RoomEventPhase::None, WkcCode::NotOpen), s(1)),
            None
        );
        flow.act(s(5));
        assert_eq!(joins(&mut flow), 0, "the retry is 5 s from the answer");
        flow.act(s(6));
        assert_eq!(joins(&mut flow), 1);
        flow.apply(&state(RoomEventPhase::SignUp, WkcCode::Ok), s(6));
        assert_eq!(flow.stage(), Stage::SignedUp);
        flow.act(s(20));
        assert_eq!(joins(&mut flow), 0);
        // Counted only in the room.
        flow.count(1, 1, 1, 0);
        let here = (1, [8.0, 0.0, 9.0]);
        assert_eq!(flow.zone_change(here, (1, [6.0, 0.0, 6.0])), Some(Cue::EnterRoom));
        assert_eq!(flow.stage(), Stage::MovingIn);
        let mate = ServerMessage::EntitySpawn(cs_proto::EntitySpawn {
            id: 9,
            kind: EntityKind::Player,
            template: 0,
            name: "Ruby".to_owned(),
            position: [0.0; 3],
            heading: 0.0,
            nation: 2,
            level: 1,
            hp_pct: 100,
            state: 0,
            appearance: Vec::new(),
            equipment: Vec::new(),
            zone_object: None,
            form: None,
            player: None,
            wear: None,
            social: None,
            standing: None,
            companion: None,
            reach_radius: None,
            arrival: None,
            npc_type: None,
        });
        flow.apply(&mate, s(21));
        flow.apply(&state(RoomEventPhase::Playing, WkcCode::Ok), s(22));
        assert_eq!(flow.stage(), Stage::Playing);
        flow.count(2, 1, 3, 0);
        assert_eq!(
            flow.apply(&state(RoomEventPhase::Decided, WkcCode::Ok), s(80)),
            Some(Cue::Hold)
        );
        assert_eq!(
            flow.zone_change((1, [6.0, 0.0, 6.0]), (1, [8.0, 0.0, 9.0])),
            Some(Cue::LeaveRoom)
        );
        flow.count(5, 5, 5, 5);
        assert_eq!(
            flow.apply(&state(RoomEventPhase::None, WkcCode::Ok), s(86)),
            Some(Cue::Over)
        );
        let record = &flow.record;
        assert_eq!(record.stage, Stage::Returned);
        assert!(record.at_return_place && record.moved_in && record.played && record.decided);
        assert_eq!((record.winner, record.outcome), (Some(2), Outcome::Lost));
        assert_eq!(record.scores, [(1, 2), (2, 3)]);
        assert_eq!((record.kills, record.deaths, record.corrections), (2, 1, 3));
        assert_eq!(
            record.mates,
            BTreeSet::from(["Load001".to_owned(), "Ruby".to_owned()])
        );
        assert!(!flow.take_log().is_empty());
    }

    /// ROM-012, ROM-013, ROM-006: a final refusal, being left out at forming and a failed room each end the flow; a
    /// room back to another place than the bot stood at is not a return.
    #[test]
    fn rom_013_refused_left_out_and_failed_end_the_flow() {
        let s = Duration::from_secs;
        let mut refused = EventFlow::new(&plan(), Style::Teams, "A", 1, s(0));
        assert_eq!(
            refused.apply(&state(RoomEventPhase::None, WkcCode::Level), s(0)),
            Some(Cue::Over)
        );
        assert_eq!(refused.stage(), Stage::Refused(WkcCode::Level));

        let mut left = EventFlow::new(&plan(), Style::Teams, "B", 1, s(0));
        left.apply(&state(RoomEventPhase::SignUp, WkcCode::Ok), s(0));
        assert_eq!(
            left.apply(&state(RoomEventPhase::None, WkcCode::Full), s(1)),
            Some(Cue::Over)
        );
        assert_eq!(left.stage(), Stage::LeftOut(WkcCode::Full));

        let mut failed = EventFlow::new(&plan(), Style::Teams, "C", 1, s(0));
        failed.apply(&state(RoomEventPhase::SignUp, WkcCode::Ok), s(0));
        failed.zone_change((1, [0.0; 3]), (1, [5.0, 0.0, 5.0]));
        assert_eq!(
            failed.apply(&state(RoomEventPhase::None, WkcCode::Failed), s(1)),
            Some(Cue::Over)
        );

        let mut astray = EventFlow::new(&plan(), Style::Squad, "D", 1, s(0));
        astray.apply(&state(RoomEventPhase::SignUp, WkcCode::Ok), s(0));
        astray.zone_change((1, [0.0; 3]), (1, [5.0, 0.0, 5.0]));
        astray.zone_change((1, [5.0, 0.0, 5.0]), (2, [0.0; 3]));
        assert!(!astray.record.at_return_place, "another zone");
        assert_eq!(
            RoomRecord::outcome_of(Style::Squad, 1, Some(SQUAD_WON)),
            Outcome::Won
        );
        assert_eq!(RoomRecord::outcome_of(Style::Squad, 1, None), Outcome::Lost);
        assert_eq!(RoomRecord::outcome_of(Style::Teams, 1, None), Outcome::Draw);
    }

    /// Engine #261: a playing bot that neither moves nor strikes for the stuck time counts one stuck spell; moving or
    /// a strike resets the watch, and so do death and the result.
    #[test]
    fn engine_261_a_bot_that_neither_moves_nor_strikes_is_stuck_once() {
        let s = Duration::from_secs;
        let mut flow = EventFlow::new(&plan(), Style::Teams, "A", 1, s(0));
        flow.apply(&state(RoomEventPhase::SignUp, WkcCode::Ok), s(0));
        flow.zone_change((1, [0.0; 3]), (1, [5.0, 0.0, 5.0]));
        assert!(!flow.watch(s(1), [5.0, 0.0, 5.0], 0, false), "not yet playing");
        flow.apply(&state(RoomEventPhase::Playing, WkcCode::Ok), s(1));
        assert!(!flow.watch(s(2), [5.0, 0.0, 5.0], 0, false));
        assert!(!flow.watch(s(40), [6.0, 0.0, 5.0], 0, false), "moved under 2 m");
        assert!(!flow.watch(s(46), [6.0, 0.0, 5.0], 1, false), "a strike");
        assert!(!flow.watch(s(90), [6.0, 0.0, 5.0], 1, false));
        assert!(
            flow.watch(s(91), [6.0, 0.0, 5.0], 1, false),
            "45 s without either"
        );
        assert!(!flow.watch(s(200), [6.0, 0.0, 5.0], 1, false), "counted once");
        assert!(!flow.watch(s(201), [6.0, 0.0, 5.0], 1, true), "dead");
        assert!(!flow.watch(s(202), [6.0, 0.0, 5.0], 1, false));
        assert_eq!(flow.record.stuck, 1);
    }

    fn record(name: &str, nation: u8, mates: &[&str], winner: Option<u8>) -> RoomRecord {
        let mut record = RoomRecord::new(name, nation, Style::Teams);
        record.stage = Stage::Returned;
        record.moved_in = true;
        record.played = true;
        record.decided = true;
        record.winner = winner;
        record.at_return_place = true;
        record.scores = vec![(1, 4), (2, 6)];
        record.kills = 2;
        record.deaths = 1;
        record.corrections = 1;
        record.mates.extend(mates.iter().map(|name| (*name).to_owned()));
        record
    }

    /// Engine #261 item 4: bots that saw a player in common are one room; the summary counts rooms, winners, kills,
    /// deaths and corrections, lists who did not come back, and passes only with every bot back, none stuck and no
    /// correction on a walkable NPC.
    #[test]
    fn engine_261_the_summary_groups_rooms_and_counts_the_run() {
        let records = vec![
            record("A1", 1, &["R1"], Some(2)),
            record("A2", 1, &["A1"], Some(2)),
            record("B1", 1, &["R2"], None),
            {
                let mut left = RoomRecord::new("C1", 1, Style::Teams);
                left.stage = Stage::LeftOut(WkcCode::Full);
                left
            },
        ];
        let summary = EventSummary::new(4, 5, &records);
        assert_eq!(summary.rooms.len(), 2);
        assert_eq!(summary.rooms[0].bots, ["A1", "A2"]);
        assert_eq!(summary.rooms[0].players, 3);
        assert_eq!(summary.rooms[0].winner, Some(2));
        assert_eq!((summary.kills, summary.deaths, summary.corrections), (6, 3, 3));
        assert_eq!(summary.wins, BTreeMap::from([(2, 1)]));
        assert_eq!(summary.draws, 1);
        assert_eq!((summary.signed_up, summary.moved_in, summary.returned), (4, 3, 3));
        assert_eq!(summary.left_out, BTreeMap::from([("Full".to_owned(), 1)]));
        assert!(summary.passed(0, 25), "{:#?}", summary.lines());
        let lines = summary.lines();
        assert!(
            lines[0].ends_with("3 back at their return place, 1 left out"),
            "{lines:?}"
        );
        assert!(
            lines[1].contains("rooms played 2; winners nation 2 1; draws 1"),
            "{lines:?}"
        );
        assert!(lines[2].contains("kills 6 deaths 3 corrections 3 (on walkable NPCs 0) stuck 0"));
        assert!(lines[3].contains("room 1: bots 2 (A1..A2)") && lines[3].contains("nation 2 won"));

        // One not back, one correction on a bridge, one stuck: each fails the run.
        let mut stray = records.clone();
        stray[1].at_return_place = false;
        let summary = EventSummary::new(4, 5, &stray);
        assert_eq!(summary.not_returned, ["A2"]);
        assert!(!summary.passed(0, 25));
        assert!(summary.passed(1, 25));
        let mut bridge = records.clone();
        bridge[0].surface_corrections = 1;
        assert!(!EventSummary::new(4, 5, &bridge).passed(5, 100));
        let mut stuck = records.clone();
        stuck[2].stuck = 1;
        assert!(!EventSummary::new(4, 5, &stuck).passed(5, 100));
        let mut undecided = records.clone();
        undecided[2].decided = false;
        assert!(!EventSummary::new(4, 5, &undecided).passed(5, 100));

        // Q-2699: left-out bots are no failures, but more than the share left out fails the run: 1 of 5 (20 %) is
        // within 25 %, 2 of 5 (40 %) is not, unless the share allows it.
        let summary = EventSummary::new(4, 5, &records);
        assert_eq!((summary.left_out_count(), summary.failures()), (1, 0));
        let mut crowded = records;
        crowded.push({
            let mut left = RoomRecord::new("C2", 1, Style::Teams);
            left.stage = Stage::LeftOut(WkcCode::TooFew);
            left
        });
        let summary = EventSummary::new(4, 5, &crowded);
        assert_eq!((summary.left_out_count(), summary.failures()), (2, 0));
        assert!(summary.too_many_left_out(25));
        assert!(!summary.passed(0, 25));
        assert!(summary.passed(0, 40));
        assert!(
            summary
                .lines()
                .iter()
                .any(|line| line == "event 4: left out TooFew: 1")
        );
    }
}
