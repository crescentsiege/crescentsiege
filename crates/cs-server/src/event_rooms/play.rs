//! Play in an event room (specs/4H §3): its clock (ROM-020), the state its players are sent (ROM-021's room part),
//! and giving up (ROM-023). Deaths and respawns (ROM-022) and the refusals of leaving (ROM-023) are the zone's
//! (`zone::event_rooms`); scores, results and rewards (ROM-025, ROM-030 to ROM-032) are [`super::results`]'.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use cs_proto::{NationScore, RoomEventPhase, RoomEventState, ServerMessage, WkcCode};
use cs_storage::{CharId, WorldId};
use tokio::time::Instant;

use super::events::Style;
use crate::zone::{Placement, Simulation, ZoneKey, ZoneSession};

/// ROM-020: play starts at the latest this long after the move.
pub(crate) const START_AFTER: Duration = Duration::from_secs(30);

/// One event room's run of play (ROM-020).
#[derive(Debug, Clone)]
pub(crate) struct Play {
    pub(crate) event: u16,
    pub(crate) run: u64,
    /// When its players were moved, on the war clock.
    pub(crate) moved: Instant,
    /// When play started, and when its time is up.
    pub(crate) started: Option<Instant>,
    pub(crate) ends: Option<Instant>,
    /// Those who gave up (ROM-023): no reward, no rejoining.
    pub(crate) gave_up: BTreeSet<CharId>,
    /// The bracket the room was formed from (ROM-031's `bracket`).
    pub(crate) bracket: usize,
    /// ROM-025: the teams' scores and the players' tallies.
    pub(crate) score: super::results::Score,
    /// ROM-030: the result, once decided.
    pub(crate) result: Option<super::results::Decision>,
    /// While set, the result's payments wait to start (a test's window on a room that is paying).
    #[cfg(feature = "test-hooks")]
    pub(crate) hold_pay: bool,
}

impl Play {
    pub(crate) fn new(event: u16, run: u64, bracket: usize, moved: Instant) -> Self {
        Self {
            event,
            run,
            moved,
            started: None,
            ends: None,
            gave_up: BTreeSet::new(),
            bracket,
            score: super::results::Score::default(),
            result: None,
            #[cfg(feature = "test-hooks")]
            hold_pay: false,
        }
    }

    /// Whether the room plays and has no result yet: scores count (ROM-025).
    pub(crate) fn scoring(&self) -> bool {
        self.started.is_some() && self.result.is_none()
    }
}

/// Whole seconds in `left`, rounded up.
pub(crate) fn whole_seconds(left: Duration) -> u32 {
    u32::try_from(left.as_secs() + u64::from(left.subsec_nanos() > 0)).unwrap_or(u32::MAX)
}

/// The teams' scores as clients see them: each nation of a `teams` event in its order, none for a `squad` (ROM-021).
pub(crate) fn scores(simulation: &Simulation, world: WorldId, play: &Play) -> Vec<NationScore> {
    simulation
        .rooms(world)
        .and_then(|rooms| rooms.definition(play.event))
        .filter(|definition| definition.style == Style::Teams)
        .map(|definition| {
            definition
                .nations
                .iter()
                .map(|&nation| NationScore {
                    nation,
                    score: play.score.teams.get(&nation).copied().unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `RoomEventState { playing }` for `play`, with `left` of play (ROM-021).
pub(crate) fn playing(simulation: &Simulation, world: WorldId, play: &Play, left: Duration) -> ServerMessage {
    ServerMessage::RoomEventState(RoomEventState {
        event: play.event,
        phase: RoomEventPhase::Playing,
        code: WkcCode::Ok,
        joined: 0,
        scores: scores(simulation, world, play),
        winner: None,
        seconds: Some(whole_seconds(left)),
    })
}

/// The players resident in a room now.
pub(crate) fn residents(simulation: &Simulation, world: WorldId, key: ZoneKey) -> Vec<ZoneSession> {
    simulation
        .world_sessions(world)
        .into_iter()
        .filter(|session| session.resident_key() == Some(key))
        .collect()
}

/// ROM-020: starts play in each room whose players have all sent `ZoneReady`, or 30 s after the move; its players
/// hear `RoomEventState { playing }` (ROM-021). Rooms that are gone are forgotten.
pub(crate) fn tick(simulation: &Arc<Simulation>, world: WorldId, now: Instant) {
    let Some(rooms) = simulation.rooms(world) else {
        return;
    };
    let mut started = Vec::new();
    {
        let keys: Vec<ZoneKey> = rooms.signups().plays.keys().copied().collect();
        for key in keys {
            if !rooms.is_open(key) {
                rooms.signups().plays.remove(&key);
                continue;
            }
            let seated = rooms.seated_in(key);
            let arrived = !seated.is_empty() && seated.iter().all(|(_, seat)| !seat.arriving);
            let mut signups = rooms.signups();
            let Some(play) = signups.plays.get_mut(&key) else {
                continue;
            };
            if play.started.is_some()
                || !(arrived || now.saturating_duration_since(play.moved) >= START_AFTER)
            {
                continue;
            }
            let length = rooms
                .definition(play.event)
                .map_or(Duration::ZERO, |definition| definition.play);
            play.started = Some(now);
            play.ends = Some(now + length);
            play.score.counted = Some(now);
            started.push((key, play.clone(), length));
        }
    }
    for (key, play, length) in started {
        tracing::info!(world, event = play.event, run = play.run, room = %key, "event room play started");
        let message = playing(simulation, world, &play, length);
        let players = residents(simulation, world, key);
        for player in &players {
            player.send_war(message.clone());
        }
        // ROM-040: `start`, to the room.
        if let Some(definition) = rooms.definition(play.event) {
            super::results::notice_room(definition, "start", &players);
        }
    }
    // ROM-025, ROM-030 to ROM-032: scores sent, results decided, rewards paid and the moves out.
    super::results::tick(simulation, world, now);
}

/// ROM-021: the state a player entering its room again is sent, when the room plays.
pub(crate) fn state_on_return(
    simulation: &Simulation,
    world: WorldId,
    key: ZoneKey,
) -> Option<ServerMessage> {
    let rooms = simulation.rooms(world)?;
    let now = simulation.wars.instant();
    let play = rooms.signups().plays.get(&key)?.clone();
    if let Some(result) = &play.result {
        return Some(super::results::decided(simulation, world, &play, result, now));
    }
    let ends = play.ends?;
    Some(playing(
        simulation,
        world,
        &play,
        ends.saturating_duration_since(now),
    ))
}

/// ROM-010: the `hostility` row of the event the room hosts, which replaces its zone's own row there; `None` for a
/// room without one (room 0, a GM's room, an event naming none).
pub(crate) fn hostility(simulation: &Simulation, world: WorldId, key: ZoneKey) -> Option<u8> {
    if key.room == 0 {
        return None;
    }
    let rooms = simulation.rooms(world)?;
    let event = rooms.signups().plays.get(&key)?.event;
    rooms.definition(event)?.hostility
}

/// ROM-023: whether the room plays now (its players may not leave by warp, return skill or town).
pub(crate) fn in_play(simulation: &Simulation, world: WorldId, key: ZoneKey) -> bool {
    simulation.rooms(world).is_some_and(|rooms| {
        rooms
            .signups()
            .plays
            .get(&key)
            .is_some_and(|play| play.started.is_some())
    })
}

/// ROM-023: `RoomEventJoin { join: false }` from a player seated in a room of `event` gives up: it goes to its return
/// place, gets no reward and cannot rejoin. `None` when the player sits in no room of that event.
pub(crate) fn give_up(
    simulation: &Simulation,
    world: WorldId,
    player: &ZoneSession,
    event: u16,
) -> Option<ServerMessage> {
    let rooms = simulation.rooms(world)?;
    let seat = rooms.seat(player.char_id).filter(|seat| seat.event == event)?;
    if let Some(play) = rooms.signups().plays.get_mut(&seat.key) {
        play.gave_up.insert(player.char_id);
    }
    // No rejoining: the seat goes now; the move out clears the stored return place.
    let mut kept = seat;
    kept.rejoin = false;
    rooms.set_seat(player.char_id, kept);
    let destination = Placement {
        zone: seat.return_place.zone,
        position: seat.return_place.position,
        heading: seat.return_place.heading,
        room: Some(0),
    };
    let handle = simulation.zone_at(world, seat.key)?;
    let character = player.char_id;
    tokio::spawn(async move {
        if let Err(error) = handle.place_in(character, destination).await {
            tracing::debug!(world, %character, %error, "a player giving up could not be moved out");
        }
    });
    tracing::info!(world, event, character = %player.char_id, room = %seat.key, "gave up an event room");
    Some(super::no_phase(event, WkcCode::Ok))
}
