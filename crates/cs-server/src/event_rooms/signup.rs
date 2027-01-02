//! Sign-ups, joining, forming and moving in (specs/4H ROM-011 to ROM-014, ROM-021's sign-up part, ROM-040's sign-up
//! notices). A sign-up's lists live in the world's [`super::Registry`]; the war tick pumps them ([`tick`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use cs_proto::{Notice, RoomEventPhase, RoomEventState, ServerMessage, WkcCode};
use cs_storage::{CharId, WorldId};
use tokio::time::Instant;

use super::events::{Definition, Style};
use super::forming::{self, Entry};
use crate::zone::{RoomEntry, Simulation, ZoneKey, ZoneSession};

/// How often the signed-up hear their list's count at most (ROM-021).
const STATE_INTERVAL: Duration = Duration::from_secs(1);
/// How often `open_room_event` is asked (ROM-011).
const RULE_INTERVAL: i64 = 60;

/// One open sign-up of an event (ROM-011).
#[derive(Debug)]
pub(crate) struct SignUp {
    pub(crate) run: u64,
    /// On the war clock.
    pub(crate) ends: Instant,
    /// One list per bracket, in sign-up order.
    pub(crate) lists: Vec<Vec<Entry>>,
    /// When each listed player joined, on the war clock (Q-2653 `always_open`).
    joined: BTreeMap<CharId, Instant>,
    dirty: bool,
    sent: Option<Instant>,
}

impl SignUp {
    /// When `bracket`'s players move in: the sign-up's end, or with `always_open` `sign_up_seconds` after the first
    /// player now on the list joined (from `now` for an empty list).
    fn ends_for(&self, definition: &Definition, bracket: usize, now: Instant) -> Instant {
        if !(definition.style == Style::Squad && definition.always_open) {
            return self.ends;
        }
        self.lists
            .get(bracket)
            .into_iter()
            .flatten()
            .filter_map(|entry| self.joined.get(&entry.character))
            .min()
            .copied()
            .unwrap_or(now)
            + definition.sign_up
    }

    fn contains(&self, character: CharId) -> bool {
        self.lists
            .iter()
            .any(|list| list.iter().any(|entry| entry.character == character))
    }

    fn count(&self, bracket: usize) -> u16 {
        u16::try_from(self.lists.get(bracket).map_or(0, Vec::len)).unwrap_or(u16::MAX)
    }
}

/// A formed room waiting for its zone to be ready, and its players (ROM-013, ROM-014).
#[derive(Debug, Clone)]
pub(crate) struct PendingRoom {
    pub(crate) key: ZoneKey,
    pub(crate) event: u16,
    pub(crate) run: u64,
    /// The bracket it was formed from (ROM-031).
    pub(crate) bracket: usize,
    pub(crate) members: Vec<Entry>,
}

/// The world's sign-ups and formed rooms.
#[derive(Debug, Default)]
pub(crate) struct Signups {
    pub(crate) open: BTreeMap<u16, SignUp>,
    pub(crate) pending: Vec<PendingRoom>,
    /// The rooms whose players were moved in, and their play (ROM-020).
    pub(crate) plays: BTreeMap<ZoneKey, super::play::Play>,
    last_run: u64,
    /// Schedule starts already opened or passed, and `upcoming` warnings already sent.
    scheduled: BTreeSet<(u16, i64)>,
    warned: BTreeSet<(u16, i64, u16)>,
    next_rule: i64,
}

fn state(
    event: u16,
    phase: RoomEventPhase,
    code: WkcCode,
    joined: u16,
    seconds: Option<u32>,
) -> ServerMessage {
    ServerMessage::RoomEventState(RoomEventState {
        event,
        phase,
        code,
        joined,
        scores: Vec::new(),
        winner: None,
        seconds,
    })
}

fn seconds_left(ends: Instant, now: Instant) -> u32 {
    let left = ends.saturating_duration_since(now);
    u32::try_from(left.as_secs() + u64::from(left.subsec_nanos() > 0)).unwrap_or(u32::MAX)
}

/// ROM-040: an event's announcement in WAR-110's form (kind `war`), to `audience`; nothing when the event names no
/// string for it.
fn notice(
    simulation: &Simulation,
    world: WorldId,
    definition: &Definition,
    name: &str,
    args: &[String],
    audience: impl Fn(&ZoneSession) -> bool,
) {
    let Some(text) = definition.notices.get(name) else {
        return;
    };
    let args: Vec<String> = std::iter::once(crate::notice_args::string_id_arg(&definition.name))
        .chain(args.iter().cloned())
        .collect();
    if args.len() > 8 || args.iter().any(|arg| arg.len() > 64) {
        return;
    }
    let message = ServerMessage::Notice(Notice {
        kind: "war".into(),
        text: Some(text.clone()),
        args,
        literal: None,
        from: None,
    });
    for player in simulation.world_sessions(world) {
        if audience(&player) {
            player.send_war(message.clone());
        }
    }
}

/// ROM-040 (Q-2675): `upcoming` and `sign_up` go to everyone of a nation of the event whose level is in any of its
/// brackets (`cancelled` to those in the cancelled bracket).
fn in_event(definition: &Definition, player: &ZoneSession) -> bool {
    definition.nations.contains(&player.nation) && definition.bracket(player.state.borrow().level).is_some()
}

/// ROM-011: opens `event`'s sign-up for `length` (the event's `sign_up_seconds` when none): its run's ID, or the
/// refusal (`not_found` for an unknown event, `in_progress` while one is open).
pub(crate) fn open(
    simulation: &Simulation,
    world: WorldId,
    event: u16,
    length: Option<Duration>,
) -> Result<u64, WkcCode> {
    open_with(simulation, world, event, length, true)
}

/// A run's ID, unique across restarts: the war clock's second, then counting on (ROM-031).
fn next_run(signups: &mut Signups, simulation: &Simulation) -> u64 {
    let clock = u64::try_from(simulation.wars.utc_now()).unwrap_or(0) << 16;
    let run = clock.max(signups.last_run + 1);
    signups.last_run = run;
    run
}

/// [`open`]; `announce` sends the `sign_up` notice (an `always_open` sign-up, opened again after each room, has none).
fn open_with(
    simulation: &Simulation,
    world: WorldId,
    event: u16,
    length: Option<Duration>,
    announce: bool,
) -> Result<u64, WkcCode> {
    let rooms = simulation.rooms(world).ok_or(WkcCode::NotFound)?;
    let definition = rooms.definition(event).ok_or(WkcCode::NotFound)?;
    let now = simulation.wars.instant();
    let run = {
        let mut signups = rooms.signups();
        if signups.open.contains_key(&event) {
            return Err(WkcCode::InProgress);
        }
        let run = next_run(&mut signups, simulation);
        signups.open.insert(
            event,
            SignUp {
                run,
                ends: now + length.unwrap_or(definition.sign_up),
                lists: vec![Vec::new(); definition.brackets.len()],
                joined: BTreeMap::new(),
                dirty: true,
                sent: None,
            },
        );
        run
    };
    tracing::info!(world, event, run, "event sign-up opened");
    if announce {
        notice(simulation, world, definition, "sign_up", &[], |player| {
            in_event(definition, player)
        });
    }
    Ok(run)
}

/// ROM-012: `RoomEventJoin` (and the NPC menu action and script verb, which do the same): always one
/// `RoomEventState` for the caller.
pub(crate) fn join(
    simulation: &Simulation,
    world: WorldId,
    player: &ZoneSession,
    event: u16,
    join: bool,
) -> ServerMessage {
    let none = |code| state(event, RoomEventPhase::None, code, 0, None);
    let Some(rooms) = simulation.rooms(world) else {
        return none(WkcCode::NotOpen);
    };
    // ROM-023: a leave from a player in a room of the event gives up.
    if !join && let Some(reply) = super::play::give_up(simulation, world, player, event) {
        return reply;
    }
    if !join {
        let mut signups = rooms.signups();
        let Some(signup) = signups.open.get_mut(&event) else {
            return none(WkcCode::Nothing);
        };
        let before: usize = signup.lists.iter().map(Vec::len).sum();
        for list in &mut signup.lists {
            list.retain(|entry| entry.character != player.char_id);
        }
        let after: usize = signup.lists.iter().map(Vec::len).sum();
        if before == after {
            return none(WkcCode::Nothing);
        }
        signup.dirty = true;
        return none(WkcCode::Ok);
    }
    let Some(definition) = rooms.definition(event) else {
        return none(WkcCode::NotOpen);
    };
    if !rooms.signups().open.contains_key(&event) {
        return none(WkcCode::NotOpen);
    }
    // ROM-012 (Q-2675): the caller's own `dead`, `other_nation`, `level` and `not_enough_points` come before
    // `party_only`'s codes.
    if let Err(code) = eligible(definition, player) {
        return none(code);
    }
    // ROM-012: with `squad` and a party, the leader's join signs up the whole party, all or none.
    let party = simulation
        .parties(world)
        .and_then(|parties| parties.snapshot(player.char_id));
    if definition.style == Style::Squad && definition.party_only {
        // Q-2653: only a whole party may sign up.
        match &party {
            None => return none(WkcCode::TooFew),
            Some(party) if party.leader != player.char_id => return none(WkcCode::NotLeader),
            Some(party) if party.members.len() < usize::from(definition.team_min) => {
                return none(WkcCode::TooFew);
            }
            Some(_) => {}
        }
    }
    let group: Vec<ZoneSession> = match &party {
        Some(party) if definition.style == Style::Squad && party.leader == player.char_id => party
            .members
            .iter()
            .filter_map(|member| simulation.session_by_character(world, CharId(member.id)))
            .collect(),
        _ => vec![player.clone()],
    };
    let party_id = party
        .as_ref()
        .filter(|party| definition.style == Style::Squad && party.leader == player.char_id)
        .map(|party| party.id);
    let now = simulation.wars.instant();
    let free = rooms.free_rooms();
    let mut signups = rooms.signups();
    let Signups { open, .. } = &mut *signups;
    let mut placed = Vec::new();
    for member in &group {
        match check(simulation, world, definition, open, event, member, free, &placed) {
            Ok(bracket) => placed.push((bracket, member)),
            Err(code) => return none(code),
        }
    }
    let Some(signup) = open.get_mut(&event) else {
        return none(WkcCode::NotOpen);
    };
    for (bracket, member) in &placed {
        if let Some(list) = signup.lists.get_mut(*bracket) {
            list.push(Entry {
                character: member.char_id,
                nation: member.nation,
                party: party_id,
            });
            signup.joined.insert(member.char_id, now);
        }
    }
    signup.dirty = true;
    let bracket = placed.first().map_or(0, |(bracket, _)| *bracket);
    state(
        event,
        RoomEventPhase::SignUp,
        WkcCode::Ok,
        signup.count(bracket),
        Some(seconds_left(signup.ends_for(definition, bracket, now), now)),
    )
}

/// ROM-012's refusals, in order: `not_open`, `dead`, `other_nation`, `level`, `not_enough_points` (Q-2653), then
/// (checked by the caller, Q-2675) `party_only`'s `not_leader` and `too_few`, then `busy`, `already`, `full`.
/// `placed`: the members of the same join already accepted.
#[allow(
    clippy::too_many_arguments,
    reason = "one check over the caller's borrowed state"
)]
fn check(
    simulation: &Simulation,
    world: WorldId,
    definition: &Definition,
    open: &BTreeMap<u16, SignUp>,
    event: u16,
    member: &ZoneSession,
    free: u16,
    placed: &[(usize, &ZoneSession)],
) -> Result<usize, WkcCode> {
    let signup = open.get(&event).ok_or(WkcCode::NotOpen)?;
    let bracket = eligible(definition, member)?;
    let seated = simulation
        .rooms(world)
        .is_some_and(|rooms| rooms.seat(member.char_id).is_some());
    let elsewhere = open
        .iter()
        .any(|(other, signup)| *other != event && signup.contains(member.char_id));
    if seated || elsewhere || simulation.wars.in_duel_or_arena(world, member.char_id) {
        return Err(WkcCode::Busy);
    }
    if signup.contains(member.char_id) {
        return Err(WkcCode::Already);
    }
    let listed = signup.lists.get(bracket).map_or(0, |list| {
        list.iter().filter(|entry| entry.nation == member.nation).count()
    }) + placed
        .iter()
        .filter(|(other, peer)| *other == bracket && peer.nation == member.nation)
        .count();
    if listed >= usize::from(definition.team_max) * usize::from(free) {
        return Err(WkcCode::Full);
    }
    Ok(bracket)
}

/// ROM-012: the player's own refusals, in order: `dead`, `other_nation`, `level` (in no bracket) and
/// `not_enough_points`; else the index of its bracket.
fn eligible(definition: &Definition, member: &ZoneSession) -> Result<usize, WkcCode> {
    let (hp, level, points) = {
        let state = member.state.borrow();
        (state.hp, state.level, state.standing.points)
    };
    if hp == 0 {
        return Err(WkcCode::Dead);
    }
    if !definition.nations.contains(&member.nation) {
        return Err(WkcCode::OtherNation);
    }
    let bracket = definition.bracket(level).ok_or(WkcCode::Level)?;
    if points < definition.min_points {
        return Err(WkcCode::NotEnoughPoints);
    }
    Ok(bracket)
}

/// ROM-013: forms `event`'s rooms now (the end of its sign-up, or ROM-041 `room form`; `solo` ignores `team_min`):
/// the rooms asked for, and each player left out told why.
pub(crate) fn form(
    simulation: &Simulation,
    world: WorldId,
    event: u16,
    solo: bool,
) -> Result<usize, WkcCode> {
    let rooms = simulation.rooms(world).ok_or(WkcCode::NotFound)?;
    let definition = rooms.definition(event).ok_or(WkcCode::NotFound)?;
    let Some(signup) = rooms.signups().open.remove(&event) else {
        return Err(WkcCode::NotInProgress);
    };
    let numbers = super::moves::numbers(simulation, definition.zone, Some(definition.rooms));
    let mut formed_rooms = 0;
    for (bracket, list) in signup.lists.iter().enumerate() {
        let free = rooms
            .free_rooms()
            .min(numbers.saturating_sub(rooms.open_in(definition.zone)));
        let formed = match definition.style {
            Style::Teams => {
                let nations = [
                    definition.nations.first().copied().unwrap_or(0),
                    definition.nations.get(1).copied().unwrap_or(0),
                ];
                forming::teams(
                    nations,
                    list,
                    free,
                    definition.team_min,
                    definition.team_max,
                    solo,
                )
            }
            Style::Squad => forming::squads(list, free, definition.team_min, definition.team_max, solo),
        };
        for (character, code) in &formed.left {
            tell(simulation, world, *character, event, *code);
        }
        if formed.rooms.is_empty() && !list.is_empty() {
            notice(simulation, world, definition, "cancelled", &[], |player| {
                definition.nations.contains(&player.nation)
                    && definition.bracket(player.state.borrow().level) == Some(bracket)
            });
        }
        formed_rooms += open_rooms(
            simulation,
            world,
            (event, definition),
            signup.run,
            bracket,
            formed.rooms,
        );
    }
    tracing::info!(
        world,
        event,
        run = signup.run,
        rooms = formed_rooms,
        "event sign-up formed"
    );
    Ok(formed_rooms)
}

/// ROM-013: opens a room of `event` for each group, whose players wait for it to be ready (ROM-014): the rooms opened.
fn open_rooms(
    simulation: &Simulation,
    world: WorldId,
    (event, definition): (u16, &Definition),
    run: u64,
    bracket: usize,
    groups: Vec<Vec<Entry>>,
) -> usize {
    let Some(rooms) = simulation.rooms(world) else {
        return 0;
    };
    let mut opened = 0;
    for members in groups {
        match super::moves::request(simulation, world, definition.zone, None) {
            Ok(key) => {
                opened += 1;
                rooms.signups().pending.push(PendingRoom {
                    key,
                    event,
                    run,
                    bracket,
                    members,
                });
            }
            Err(error) => {
                tracing::warn!(world, event, %error, "an event room could not be opened");
                for entry in members {
                    tell(simulation, world, entry.character, event, WkcCode::Failed);
                }
            }
        }
    }
    opened
}

/// Q-2653 `sign_up_ends_when_full` and `always_open` (`squad`): the groups of each open sign-up that move in now,
/// without waiting for its end: one that reaches `team_max` or, with `sign_up_ends_when_full` and `party_only`, a
/// party, at once; with `always_open`, one with at least `team_min` once `sign_up_seconds` have passed since its first
/// player joined. Each batch is a run of its own (ROM-031 pays once per run). The rest stay on the list. Answers the
/// `sign_up_ends_when_full` sign-ups (not `always_open`) that have no free room left after a move: they end now.
fn move_ready_groups(simulation: &Simulation, world: WorldId) -> Vec<u16> {
    let Some(rooms) = simulation.rooms(world) else {
        return Vec::new();
    };
    let now = simulation.wars.instant();
    let mut ending = Vec::new();
    let events: Vec<u16> = rooms.signups().open.keys().copied().collect();
    for event in events {
        let Some(definition) = rooms.definition(event) else {
            continue;
        };
        if definition.style != Style::Squad || !(definition.always_open || definition.sign_up_ends_when_full)
        {
            continue;
        }
        let numbers = super::moves::numbers(simulation, definition.zone, Some(definition.rooms));
        let free = || {
            rooms
                .free_rooms()
                .min(numbers.saturating_sub(rooms.open_in(definition.zone)))
        };
        let mut moved = false;
        for bracket in 0..definition.brackets.len() {
            let free_rooms = free();
            let (ready, run) = {
                let mut signups = rooms.signups();
                let Some(signup) = signups.open.get(&event) else {
                    break;
                };
                let list = signup.lists.get(bracket).cloned().unwrap_or_default();
                let formed =
                    forming::squads(&list, free_rooms, definition.team_min, definition.team_max, false);
                let ready: Vec<Vec<Entry>> = formed
                    .rooms
                    .into_iter()
                    .filter(|group| {
                        let first = group
                            .iter()
                            .filter_map(|entry| signup.joined.get(&entry.character))
                            .min();
                        group.len() >= usize::from(definition.team_max)
                            || (definition.sign_up_ends_when_full
                                && definition.party_only
                                && group.first().is_some_and(|entry| entry.party.is_some()))
                            || (definition.always_open
                                && first.is_some_and(|first| {
                                    now.saturating_duration_since(*first) >= definition.sign_up
                                }))
                    })
                    .collect();
                if ready.is_empty() {
                    continue;
                }
                let run = next_run(&mut signups, simulation);
                let Some(signup) = signups.open.get_mut(&event) else {
                    break;
                };
                for entry in ready.iter().flatten() {
                    for list in &mut signup.lists {
                        list.retain(|listed| listed.character != entry.character);
                    }
                    signup.joined.remove(&entry.character);
                }
                signup.dirty = true;
                (ready, run)
            };
            moved |= open_rooms(simulation, world, (event, definition), run, bracket, ready) > 0;
        }
        if moved && !definition.always_open && free() == 0 {
            ending.push(event);
        }
    }
    ending
}

/// A `RoomEventState { none, code }` to one character, if it is online (ROM-013, ROM-014, ROM-006).
fn tell(simulation: &Simulation, world: WorldId, character: CharId, event: u16, code: WkcCode) {
    if let Some(session) = simulation.session_by_character(world, character) {
        session.send_war(state(event, RoomEventPhase::None, code, 0, None));
    }
}

/// ROM-014: moves the players of the formed rooms that are ready, each checked again (online, alive, not busy; one
/// that fails is dropped with the code). A room that failed to open tells its players (ROM-006).
fn fill_ready_rooms(simulation: &Arc<Simulation>, world: WorldId) {
    let Some(rooms) = simulation.rooms(world) else {
        return;
    };
    let pending = std::mem::take(&mut rooms.signups().pending);
    let mut waiting = Vec::new();
    for room in pending {
        if rooms.handle(room.key).is_none() {
            if rooms.is_open(room.key) {
                waiting.push(room);
            } else {
                for entry in &room.members {
                    tell(simulation, world, entry.character, room.event, WkcCode::Failed);
                }
            }
            continue;
        }
        let Some(definition) = rooms.definition(room.event).cloned() else {
            continue;
        };
        // ROM-020: the room's clock runs from the move.
        rooms.signups().plays.insert(
            room.key,
            super::play::Play::new(room.event, room.run, room.bracket, simulation.wars.instant()),
        );
        // ROM-015: with `party`, each team becomes parties of at most the party limit, in room order.
        if definition.party
            && let Some(parties) = simulation.parties(world)
        {
            let mut nations: Vec<u8> = Vec::new();
            for entry in &room.members {
                if !nations.contains(&entry.nation) {
                    nations.push(entry.nation);
                }
            }
            for nation in nations {
                let team: Vec<CharId> = room
                    .members
                    .iter()
                    .filter(|entry| entry.nation == nation || definition.style == Style::Squad)
                    .map(|entry| entry.character)
                    .collect();
                parties.form_room_parties(&team);
                if definition.style == Style::Squad {
                    break;
                }
            }
        }
        for entry in room.members {
            let Some(player) = simulation.session_by_character(world, entry.character) else {
                continue;
            };
            let code = if player.state.borrow().hp == 0 {
                Some(WkcCode::Dead)
            } else if rooms.seat(entry.character).is_some()
                || simulation.wars.in_duel_or_arena(world, entry.character)
            {
                Some(WkcCode::Busy)
            } else {
                None
            };
            if let Some(code) = code {
                tell(simulation, world, entry.character, room.event, code);
                continue;
            }
            let move_in = RoomEntry {
                key: room.key,
                event: room.event,
                run: room.run,
                // ROM-014: a team's arrival is its nation's bind; a squad's any nation's.
                nation: match definition.style {
                    Style::Teams => entry.nation,
                    Style::Squad => 0,
                },
                rejoin: definition.rejoin,
                at: None,
            };
            let simulation = simulation.clone();
            let event = room.event;
            tokio::spawn(async move {
                if let Err(error) = super::moves::enter(&simulation, world, &player, move_in).await {
                    tracing::debug!(world, event, %error, "a formed player could not be moved in");
                    tell(&simulation, world, player.char_id, event, WkcCode::Failed);
                }
            });
        }
    }
    rooms.signups().pending.extend(waiting);
}

/// ROM-011's schedule and rule, ROM-021's counts, the end of each sign-up (ROM-013) and the moves in (ROM-014): one
/// turn of the world's events, from the war tick.
pub(crate) async fn tick(simulation: &Arc<Simulation>, world: WorldId) {
    let Some(rooms) = simulation.rooms(world) else {
        return;
    };
    let now = simulation.wars.instant();
    let utc = simulation.wars.utc_now();
    let offset = simulation.wars.utc_offset_minutes();

    // ROM-011: the schedule: `upcoming` warnings, and sign-ups opened at their start (or with the time left when the
    // server starts inside one).
    let mut opening = Vec::new();
    for row in rooms.schedule() {
        let Some(definition) = rooms.definition(row.event) else {
            continue;
        };
        let length = i64::try_from(definition.sign_up.as_secs()).unwrap_or(i64::MAX);
        for start in row.starts(utc, offset) {
            let mut signups = rooms.signups();
            for &minutes in &row.warn {
                let at = start - i64::from(minutes) * 60;
                if (at..at + 60).contains(&utc) && signups.warned.insert((row.event, start, minutes)) {
                    drop(signups);
                    notice(
                        simulation,
                        world,
                        definition,
                        "upcoming",
                        &[minutes.to_string()],
                        |player| in_event(definition, player),
                    );
                    signups = rooms.signups();
                }
            }
            if (start..start + length).contains(&utc) && signups.scheduled.insert((row.event, start)) {
                let left = u64::try_from(start + length - utc).unwrap_or(0);
                opening.push((row.event, Duration::from_secs(left)));
            }
        }
    }
    // ROM-011: `open_room_event(event, time)`, once a minute.
    let ask_rule = {
        let mut signups = rooms.signups();
        let due = utc >= signups.next_rule;
        if due {
            signups.next_rule = utc - utc.rem_euclid(RULE_INTERVAL) + RULE_INTERVAL;
        }
        due
    };
    if ask_rule {
        for &event in rooms.definitions().keys() {
            if !rooms.signups().open.contains_key(&event) && simulation.wars.open_room_event(event, utc).await
            {
                opening.push((
                    event,
                    rooms.definition(event).map_or(Duration::ZERO, |d| d.sign_up),
                ));
            }
        }
    }
    for (event, length) in opening {
        if let Err(code) = open(simulation, world, event, Some(length)) {
            tracing::debug!(world, event, ?code, "scheduled event sign-up not opened");
        }
    }
    // Q-2653 `always_open` (`squad`): the sign-up is open all the time, again as soon as a form has ended it.
    let closed: Vec<u16> = {
        let signups = rooms.signups();
        rooms
            .definitions()
            .iter()
            .filter(|(event, definition)| {
                definition.style == Style::Squad
                    && definition.always_open
                    && !signups.open.contains_key(event)
            })
            .map(|(&event, _)| event)
            .collect()
    };
    for event in closed {
        if let Err(code) = open_with(simulation, world, event, None, false) {
            tracing::debug!(world, event, ?code, "always-open event sign-up not opened");
        }
    }

    // ROM-012: leaving the world, or a level out of the bracket, takes a player off the list; ROM-021: the counts.
    let mut due = Vec::new();
    let mut counts = Vec::new();
    {
        let mut signups = rooms.signups();
        for (&event, signup) in &mut signups.open {
            let Some(definition) = rooms.definition(event) else {
                continue;
            };
            for (bracket, list) in signup.lists.iter_mut().enumerate() {
                let before = list.len();
                list.retain(|entry| {
                    simulation
                        .session_by_character(world, entry.character)
                        .is_some_and(|session| {
                            session.online()
                                && definition.bracket(session.state.borrow().level) == Some(bracket)
                        })
                });
                signup.dirty |= list.len() != before;
            }
            let listed: BTreeSet<CharId> = signup
                .lists
                .iter()
                .flatten()
                .map(|entry| entry.character)
                .collect();
            signup.joined.retain(|character, _| listed.contains(character));
            let always_open = definition.style == Style::Squad && definition.always_open;
            if now >= signup.ends && !always_open {
                due.push(event);
            } else if signup.dirty
                && signup
                    .sent
                    .is_none_or(|sent| now.saturating_duration_since(sent) >= STATE_INTERVAL)
            {
                signup.dirty = false;
                signup.sent = Some(now);
                for (bracket, list) in signup.lists.iter().enumerate() {
                    let joined = signup.count(bracket);
                    let seconds = seconds_left(signup.ends_for(definition, bracket, now), now);
                    counts.extend(list.iter().map(|entry| (entry.character, event, joined, seconds)));
                }
            }
        }
    }
    for (character, event, joined, seconds) in counts {
        if let Some(session) = simulation.session_by_character(world, character) {
            session.send_war(state(
                event,
                RoomEventPhase::SignUp,
                WkcCode::Ok,
                joined,
                Some(seconds),
            ));
        }
    }
    due.extend(move_ready_groups(simulation, world));
    for event in due {
        if let Err(code) = form(simulation, world, event, false) {
            tracing::debug!(world, event, ?code, "event sign-up not formed");
        }
    }
    fill_ready_rooms(simulation, world);
    super::play::tick(simulation, world, simulation.wars.instant());
}
