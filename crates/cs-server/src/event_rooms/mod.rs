//! Event rooms (specs/4H §1): private copies of a zone, each a zone task of its own (ROM-001), opened and closed
//! while the world runs (ROM-003). Named apart from chat rooms (`zone::social::rooms`) and arena rooms.
//!
//! The [`Registry`] of a hosted world keeps the open rooms and their numbers, paces their starts, and knows who sits
//! in which room and where each of them returns to (ROM-005). The zone supervisor owns the rooms' tasks
//! ([`crate::zone::StartRoom`]); the war tick pumps the registry ([`pump`]).

pub(crate) mod events;
pub(crate) mod forming;
pub(crate) mod gm;
pub(crate) mod moves;
pub(crate) mod play;
pub(crate) mod results;
pub(crate) mod seats;
pub(crate) mod signup;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use cs_profile::Profile;
use cs_profile::engine::server::{ROOM_EVENTS_EMPTY_SECONDS, ROOM_EVENTS_MAX, ROOM_EVENTS_OPEN_PER_SECOND};
use cs_storage::{CharId, ZoneId};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::zone::{ZoneHandle, ZoneKey};

pub(crate) use seats::{ReturnPlace, Seat};

/// Room numbers a zone offers when its server file names none and no event says otherwise (`room_event.rooms`'
/// default, ROM-002, ROM-010).
pub(crate) const DEFAULT_ROOM_NUMBERS: u16 = 20;

/// `room_events.*` (ROM-003, Q-2651).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Settings {
    /// At most this many rooms open at once in the hosted world, over all events.
    pub(crate) max: usize,
    /// How long a room may stay empty before it closes.
    pub(crate) empty: Duration,
    /// Rooms started per second at most (ARCH-081).
    pub(crate) open_per_second: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            max: 60,
            empty: Duration::from_secs(60),
            open_per_second: 4,
        }
    }
}

impl Settings {
    pub(crate) fn load(profile: &Profile) -> Self {
        let default = Self::default();
        let int = |key| profile.int(key).and_then(|value| u64::try_from(value).ok());
        Self {
            max: int(ROOM_EVENTS_MAX)
                .and_then(|value| usize::try_from(value).ok())
                .unwrap_or(default.max),
            empty: int(ROOM_EVENTS_EMPTY_SECONDS).map_or(default.empty, Duration::from_secs),
            open_per_second: int(ROOM_EVENTS_OPEN_PER_SECOND)
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or(default.open_per_second),
        }
    }
}

/// Why a room could not be opened or entered (ROM-003, ROM-006).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum RoomError {
    #[error("no such zone")]
    UnknownZone,
    #[error("the world has room_events.max rooms open")]
    Full,
    #[error("every room number of the zone is in use")]
    NoNumber,
    #[error("that room number is in use")]
    Taken,
    #[error("the zone has no such room number")]
    OutOfRange,
    #[error("the room is not open")]
    NotOpen,
    #[error("the room could not be opened")]
    Failed,
}

/// Where a room is in its life (ROM-003).
#[derive(Debug, Clone)]
enum State<H> {
    /// Numbered, waiting for its turn to start.
    Queued,
    /// Its task builds the zone and creates its spawns.
    Opening,
    /// Its zone reported ready: it takes players.
    Ready {
        handle: H,
        /// Since when no player has been in it nor on the way in.
        empty_since: Option<Instant>,
    },
    /// Told to stop; its task is ending.
    Closing,
}

/// What [`Registry::rooms`] lists for one open room (ROM-041 `room list`, ROM-043).
#[derive(Debug, Clone)]
pub(crate) struct RoomView<H = ZoneHandle> {
    pub(crate) key: ZoneKey,
    pub(crate) state: &'static str,
    pub(crate) handle: Option<H>,
    pub(crate) seats: usize,
}

#[derive(Debug)]
struct Inner<H> {
    rooms: BTreeMap<ZoneKey, State<H>>,
    queue: VecDeque<ZoneKey>,
    /// The start of the current pacing second and the rooms started in it.
    window: Option<(Instant, u32)>,
    seats: BTreeMap<CharId, Seat>,
    only_rooms: BTreeSet<ZoneId>,
}

/// The event rooms of one hosted world (ROM-003, ROM-005).
#[derive(Debug)]
pub(crate) struct Registry<H = ZoneHandle> {
    settings: Settings,
    inner: Mutex<Inner<H>>,
    /// Bumped whenever a room becomes ready, fails or ends, for those waiting on one.
    changed: watch::Sender<u64>,
    /// The world's events (ROM-010), by ID.
    definitions: BTreeMap<u16, events::Definition>,
    /// Their sign-up schedule (ROM-011).
    schedule: Vec<events::ScheduleRow>,
    /// Sign-ups and formed rooms waiting to be filled (ROM-011 to ROM-014).
    signups: Mutex<signup::Signups>,
}

impl<H: Clone> Registry<H> {
    pub(crate) fn new(settings: Settings) -> Self {
        Self {
            settings,
            inner: Mutex::new(Inner {
                rooms: BTreeMap::new(),
                queue: VecDeque::new(),
                window: None,
                seats: BTreeMap::new(),
                only_rooms: BTreeSet::new(),
            }),
            changed: watch::Sender::new(0),
            definitions: BTreeMap::new(),
            schedule: Vec::new(),
            signups: Mutex::default(),
        }
    }

    /// The registry of a world whose profile defines `definitions` (ROM-010); their `only_rooms` zones refuse ordinary
    /// entry to room 0 (ROM-004).
    pub(crate) fn with_events(
        settings: Settings,
        definitions: BTreeMap<u16, events::Definition>,
        schedule: Vec<events::ScheduleRow>,
    ) -> Self {
        let mut registry = Self::new(settings);
        registry.set_only_rooms(events::only_rooms_zones(&definitions));
        registry.definitions = definitions;
        registry.schedule = schedule;
        registry
    }

    /// `room_events.*` (ROM-003).
    pub(crate) fn settings(&self) -> Settings {
        self.settings
    }

    /// The sign-up schedule (ROM-011).
    pub(crate) fn schedule(&self) -> &[events::ScheduleRow] {
        &self.schedule
    }

    /// How many rooms of `zone` are numbered (any state).
    pub(crate) fn open_in(&self, zone: ZoneId) -> u16 {
        let count = self.inner().rooms.keys().filter(|key| key.zone == zone).count();
        u16::try_from(count).unwrap_or(u16::MAX)
    }

    /// An event of the world (ROM-010).
    pub(crate) fn definition(&self, event: u16) -> Option<&events::Definition> {
        self.definitions.get(&event)
    }

    pub(crate) fn definitions(&self) -> &BTreeMap<u16, events::Definition> {
        &self.definitions
    }

    /// The world's sign-ups and formed rooms (ROM-011 to ROM-014). Never held across an await.
    pub(crate) fn signups(&self) -> MutexGuard<'_, signup::Signups> {
        self.signups.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Rooms the world may still open, over all events (ROM-003 `room_events.max`).
    pub(crate) fn free_rooms(&self) -> u16 {
        let open = self.inner().rooms.len();
        u16::try_from(self.settings.max.saturating_sub(open)).unwrap_or(u16::MAX)
    }

    fn inner(&self) -> MutexGuard<'_, Inner<H>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn bump(&self) {
        self.changed.send_modify(|count| *count = count.wrapping_add(1));
    }

    /// Numbers the lowest free room of `zone` among `1..=numbers` and queues it to start (ROM-003): refused when
    /// the world has `room_events.max` rooms open or every number is in use.
    pub(crate) fn request_open(&self, zone: ZoneId, numbers: u16) -> Result<ZoneKey, RoomError> {
        let mut inner = self.inner();
        if inner.rooms.len() >= self.settings.max {
            return Err(RoomError::Full);
        }
        let room = (1..=numbers)
            .find(|&room| !inner.rooms.contains_key(&ZoneKey::new(zone, room)))
            .ok_or(RoomError::NoNumber)?;
        let key = ZoneKey::new(zone, room);
        inner.rooms.insert(key, State::Queued);
        inner.queue.push_back(key);
        Ok(key)
    }

    /// Queues room `room` of `zone` to start, when that number is free and within `1..=numbers` (the GM's
    /// `room enter`, ROM-041).
    pub(crate) fn request_number(&self, key: ZoneKey, numbers: u16) -> Result<ZoneKey, RoomError> {
        let mut inner = self.inner();
        if !(1..=numbers).contains(&key.room) {
            return Err(RoomError::OutOfRange);
        }
        if inner.rooms.contains_key(&key) {
            return Err(RoomError::Taken);
        }
        if inner.rooms.len() >= self.settings.max {
            return Err(RoomError::Full);
        }
        inner.rooms.insert(key, State::Queued);
        inner.queue.push_back(key);
        Ok(key)
    }

    /// The queued rooms whose turn it is at `now`: at most `room_events.open_per_second` in any second of the
    /// world's clock (ROM-003, ARCH-081). They are marked opening.
    pub(crate) fn due_starts(&self, now: Instant) -> Vec<ZoneKey> {
        let mut inner = self.inner();
        let (since, started) = match inner.window {
            Some((since, started)) if now.saturating_duration_since(since) < Duration::from_secs(1) => {
                (since, started)
            }
            _ => (now, 0),
        };
        let allowance = self.settings.open_per_second.saturating_sub(started);
        let mut due = Vec::new();
        while due.len() < allowance as usize {
            let Some(key) = inner.queue.pop_front() else { break };
            if let Some(state) = inner.rooms.get_mut(&key)
                && matches!(state, State::Queued)
            {
                *state = State::Opening;
                due.push(key);
            }
        }
        let started = started.saturating_add(u32::try_from(due.len()).unwrap_or(u32::MAX));
        inner.window = Some((since, started));
        due
    }

    /// The room's zone reports ready (ROM-003): it takes players from now on. False when the room was closed
    /// meanwhile; its task then ends.
    pub(crate) fn ready(&self, key: ZoneKey, handle: H, now: Instant) -> bool {
        let ready = {
            let mut inner = self.inner();
            match inner.rooms.get_mut(&key) {
                Some(state @ State::Opening) => {
                    *state = State::Ready {
                        handle,
                        empty_since: Some(now),
                    };
                    true
                }
                _ => false,
            }
        };
        self.bump();
        ready
    }

    /// The room could not be opened (ROM-006): its number is free again.
    pub(crate) fn failed(&self, key: ZoneKey) {
        self.inner().rooms.remove(&key);
        self.bump();
    }

    /// The room's task ended: whether it was closed on purpose (else its zone stopped, ROM-006). Its number is free
    /// again.
    pub(crate) fn exited(&self, key: ZoneKey) -> bool {
        let closed = matches!(self.inner().rooms.remove(&key), Some(State::Closing) | None);
        self.bump();
        closed
    }

    /// The handle of a ready room.
    pub(crate) fn handle(&self, key: ZoneKey) -> Option<H> {
        match self.inner().rooms.get(&key) {
            Some(State::Ready { handle, .. }) => Some(handle.clone()),
            _ => None,
        }
    }

    /// Whether the room is numbered and not yet closing (queued, opening or ready).
    pub(crate) fn is_open(&self, key: ZoneKey) -> bool {
        matches!(
            self.inner().rooms.get(&key),
            Some(State::Queued | State::Opening | State::Ready { .. })
        )
    }

    /// Whether the room's number is taken (any state, a closing room's included).
    #[cfg_attr(
        not(feature = "test-hooks"),
        allow(dead_code, reason = "test hooks wait on a room's end")
    )]
    pub(crate) fn is_numbered(&self, key: ZoneKey) -> bool {
        self.inner().rooms.contains_key(&key)
    }

    /// Marks a room closing and gives its handle, to be told to stop (ROM-003).
    pub(crate) fn begin_close(&self, key: ZoneKey) -> Option<H> {
        let mut inner = self.inner();
        let state = inner.rooms.get_mut(&key)?;
        match std::mem::replace(state, State::Closing) {
            State::Ready { handle, .. } => Some(handle),
            State::Queued | State::Opening => {
                // Not started, or still building: it ends as soon as it reports (`ready` refuses it).
                inner.queue.retain(|queued| *queued != key);
                None
            }
            State::Closing => None,
        }
    }

    /// Records how many players are in each ready room, or on their way in, at `now`; the rooms empty for
    /// `room_events.empty_seconds` are returned to be closed (ROM-003).
    pub(crate) fn empty_rooms(&self, now: Instant, occupied: &BTreeMap<ZoneKey, u32>) -> Vec<ZoneKey> {
        let mut inner = self.inner();
        let arriving: BTreeSet<ZoneKey> = inner
            .seats
            .values()
            .filter(|seat| seat.arriving)
            .map(|seat| seat.key)
            .collect();
        let mut expired = Vec::new();
        for (key, state) in &mut inner.rooms {
            let State::Ready { empty_since, .. } = state else {
                continue;
            };
            if occupied.get(key).copied().unwrap_or(0) > 0 || arriving.contains(key) {
                *empty_since = None;
            } else {
                let since = *empty_since.get_or_insert(now);
                if now.saturating_duration_since(since) >= self.settings.empty {
                    expired.push(*key);
                }
            }
        }
        expired
    }

    /// The ready rooms and their handles.
    pub(crate) fn ready_rooms(&self) -> Vec<(ZoneKey, H)> {
        self.inner()
            .rooms
            .iter()
            .filter_map(|(key, state)| match state {
                State::Ready { handle, .. } => Some((*key, handle.clone())),
                _ => None,
            })
            .collect()
    }

    /// Every numbered room, for `room list` (ROM-041).
    pub(crate) fn rooms(&self) -> Vec<RoomView<H>> {
        let inner = self.inner();
        inner
            .rooms
            .iter()
            .map(|(key, state)| RoomView {
                key: *key,
                state: match state {
                    State::Queued => "queued",
                    State::Opening => "opening",
                    State::Ready { .. } => "ready",
                    State::Closing => "closing",
                },
                handle: match state {
                    State::Ready { handle, .. } => Some(handle.clone()),
                    _ => None,
                },
                seats: inner.seats.values().filter(|seat| seat.key == *key).count(),
            })
            .collect()
    }

    /// Waits until a room has become ready, failed or ended since `seen`; gives the new count.
    #[cfg_attr(
        not(feature = "test-hooks"),
        allow(dead_code, reason = "test hooks wait on rooms")
    )]
    pub(crate) async fn changed_since(&self, seen: u64) -> u64 {
        let mut changes = self.changed.subscribe();
        let _ = changes.wait_for(|count| *count != seen).await;
        *changes.borrow()
    }

    #[cfg_attr(
        not(feature = "test-hooks"),
        allow(dead_code, reason = "test hooks wait on rooms")
    )]
    pub(crate) fn change_count(&self) -> u64 {
        *self.changed.borrow()
    }

    /// ROM-004: whether room 0 of `zone` refuses ordinary entry (an event with `only_rooms` names it).
    pub(crate) fn only_rooms(&self, zone: ZoneId) -> bool {
        self.inner().only_rooms.contains(&zone)
    }

    /// ROM-004: the zones whose room 0 refuses ordinary entry; part 2's events set them from `[[room_event]]`.
    #[cfg_attr(
        not(feature = "test-hooks"),
        allow(dead_code, reason = "set by events and test hooks")
    )]
    pub(crate) fn set_only_rooms(&self, zones: BTreeSet<ZoneId>) {
        self.inner().only_rooms = zones;
    }

    /// The seat of `character`, if it sits in a room (ROM-005).
    pub(crate) fn seat(&self, character: CharId) -> Option<Seat> {
        self.inner().seats.get(&character).copied()
    }

    pub(crate) fn set_seat(&self, character: CharId, seat: Seat) {
        self.inner().seats.insert(character, seat);
    }

    /// Marks a seated character as arrived in (or no longer on its way to) its room.
    pub(crate) fn arrived(&self, character: CharId) {
        if let Some(seat) = self.inner().seats.get_mut(&character) {
            seat.arriving = false;
        }
    }

    pub(crate) fn take_seat(&self, character: CharId) -> Option<Seat> {
        self.inner().seats.remove(&character)
    }

    /// The characters seated in `key`, with their seats.
    pub(crate) fn seated_in(&self, key: ZoneKey) -> Vec<(CharId, Seat)> {
        self.inner()
            .seats
            .iter()
            .filter(|(_, seat)| seat.key == key)
            .map(|(id, seat)| (*id, *seat))
            .collect()
    }
}

#[cfg(test)]
mod tests;

/// SVD-010: the zones whose server file has spawns with `room` >= 1 that no event names (`event_zones`): each with its
/// rows and their copies. Those copies are created in no room and never in the ordinary zone.
pub(crate) fn unused_room_spawns<'a>(
    zones: impl IntoIterator<Item = (ZoneId, &'a [cs_formats::zone_server::Spawn])>,
    event_zones: &BTreeSet<ZoneId>,
) -> Vec<(ZoneId, usize, u32)> {
    zones
        .into_iter()
        .filter(|(zone, _)| !event_zones.contains(zone))
        .filter_map(|(zone, spawns)| {
            let waiting: Vec<_> = spawns.iter().filter(|spawn| spawn.room >= 1).collect();
            let copies = waiting.iter().map(|spawn| u32::from(spawn.count)).sum();
            (!waiting.is_empty()).then_some((zone, waiting.len(), copies))
        })
        .collect()
}

/// SVD-010: warns once at start for each zone whose room spawns no event uses; a package converted before rooms
/// existed may carry a group number there, which converting it again fixes.
pub(crate) fn warn_unused_room_spawns(maps: &crate::zone::ZoneMaps, event_zones: &BTreeSet<ZoneId>) {
    let zones = maps
        .iter()
        .map(|(&zone, map)| (zone, map.server.data.spawns.as_slice()));
    for (zone, rows, copies) in unused_room_spawns(zones, event_zones) {
        tracing::warn!(
            zone,
            rows,
            copies,
            "spawns wait for an event room that no event names; they are created nowhere (a package converted \
             again fixes an old one that used the column for something else)"
        );
    }
}

/// A `RoomEventState` with no phase and `code` (ROM-006, ROM-012, ROM-013): a refusal, a failure or a cancel.
pub(crate) fn no_phase(event: u16, code: cs_proto::WkcCode) -> cs_proto::ServerMessage {
    cs_proto::ServerMessage::RoomEventState(cs_proto::RoomEventState {
        event,
        phase: cs_proto::RoomEventPhase::None,
        code,
        joined: 0,
        scores: Vec::new(),
        winner: None,
        seconds: None,
    })
}

/// ROM-012: `RoomEventJoin`, always answered with one `RoomEventState` (ROM-042).
pub(crate) fn join(
    simulation: &crate::zone::Simulation,
    world: cs_storage::WorldId,
    player: &crate::zone::ZoneSession,
    request: &cs_proto::RoomEventJoin,
) -> cs_proto::ServerMessage {
    signup::join(simulation, world, player, request.event, request.join)
}

/// What [`pump`] needs of a hosted world to start its rooms.
pub(crate) struct WorldParts<'a> {
    pub(crate) world: cs_storage::WorldId,
    pub(crate) simulation: &'a std::sync::Arc<crate::zone::Simulation>,
    pub(crate) maps: &'a std::sync::Arc<crate::zone::ZoneMaps>,
    pub(crate) population: &'a std::sync::Arc<crate::zone::Population>,
    pub(crate) clock: &'a std::sync::Arc<crate::clock::WorldClock>,
}

/// One turn of a world's rooms, from the war tick on the world's clock (ROM-003): starts the queued rooms whose turn
/// it is, and closes the rooms empty for `room_events.empty_seconds`.
pub(crate) async fn pump(parts: &WorldParts<'_>) {
    let Some(rooms) = parts.simulation.rooms(parts.world) else {
        return;
    };
    // ROM-011 to ROM-014: sign-ups, forming and the moves into ready rooms.
    signup::tick(parts.simulation, parts.world).await;
    let now = parts.simulation.wars.instant();
    for key in rooms.due_starts(now) {
        let Some(map) = parts.maps.get(&key.zone) else {
            rooms.failed(key);
            continue;
        };
        let started = parts.simulation.start_room(crate::zone::StartRoom {
            world: parts.world,
            key,
            map: map.clone(),
            population: parts.population.clone(),
            time: parts.clock.clone(),
            simulation: parts.simulation.clone(),
            maps: parts.maps.clone(),
        });
        if !started {
            rooms.failed(key);
        }
    }
    let mut occupied = BTreeMap::new();
    for (key, handle) in rooms.ready_rooms() {
        let residents = handle.residents().await;
        occupied.insert(key, u32::try_from(residents).unwrap_or(u32::MAX));
    }
    for key in rooms.empty_rooms(now, &occupied) {
        close(parts.simulation, parts.world, key).await;
    }
}

/// Closes a room (ROM-003): its number stays taken until its task has ended. Players still in it must have been
/// moved out first.
pub(crate) async fn close(simulation: &crate::zone::Simulation, world: cs_storage::WorldId, key: ZoneKey) {
    let Some(rooms) = simulation.rooms(world) else {
        return;
    };
    if let Some(handle) = rooms.begin_close(key) {
        simulation.unregister(world, key);
        if !handle.stop().await {
            // Its task has already ended: nothing will report the exit but the supervisor's own watch.
            tracing::debug!(
                world,
                zone = key.zone,
                room = key.room,
                "closed room was already stopped"
            );
        }
    }
}
