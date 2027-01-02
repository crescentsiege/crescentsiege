//! A zone's side of event rooms (specs/4H): moving a player into a room with its return place (ROM-005, ROM-014),
//! settling its seat when it arrives anywhere, and room 0 of an event zone refusing ordinary entry (ROM-004).

use cs_proto::{EntityDespawnReason, Role, ServerMessage, SystemMessage, SystemMessageStyle};
use cs_storage::{CharId, RoomReturn};
use tokio::sync::oneshot;
use tracing::{debug, warn};

use super::{Placement, Zone, ZoneError, ZoneKey, ZoneMap};
use crate::event_rooms::{ReturnPlace, Seat};

/// ROM-022: a respawn request in an event room.
pub(super) enum RoomRespawn {
    /// Not seated in this room for an event: the zone's own respawn rules.
    NotSeated,
    /// Before `respawn_seconds`: ignored.
    TooEarly,
    /// At the team's arrival in this room.
    At(Placement, super::ZoneHandle),
}

/// A queued move into a room: its return-place write and where it goes once that is acknowledged (Q-2669).
pub(super) struct PendingRoomEntry {
    character: CharId,
    entity: cs_proto::EntityId,
    entry: RoomEntry,
    return_place: ReturnPlace,
    destination: Placement,
    write: cs_storage::StorageReply<()>,
}

/// A move into a room (ROM-014, ROM-041 `room enter`, ROM-004A a GM's `goto`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct RoomEntry {
    pub(crate) key: ZoneKey,
    /// The event and run (0 without one).
    pub(crate) event: u16,
    pub(crate) run: u64,
    /// The team's nation; 0 for an onlooker in no team.
    pub(crate) nation: u8,
    pub(crate) rejoin: bool,
    /// A point in the room (a GM following a player); else the team's arrival.
    pub(crate) at: Option<([f32; 3], f32)>,
}

/// ROM-014: a team's arrival in a room: the zone's first usable `[[bind]]` of the nation (any nation for 0), else
/// the zone's start, each through the arrival check (ZON-050).
pub(crate) fn room_arrival(map: &ZoneMap, nation: u8) -> Option<([f32; 3], f32)> {
    map.server
        .data
        .binds
        .iter()
        .filter(|bind| nation == 0 || bind.nation == nation)
        .find_map(|bind| {
            map.arrival(bind.position, bind.heading)
                .map(|position| (position, bind.heading))
        })
        .or_else(|| {
            let start = &map.server.data.start;
            map.arrival(start.position, start.heading)
                .map(|position| (position, start.heading))
        })
}

impl Zone {
    /// ROM-005, ROM-014: moves a resident into a ready room. Its return place (where it stands now) is stored with
    /// the character first, so that a crash after the move still brings it back: the write is queued and the zone's
    /// tick never waits for it (Q-2669); the move follows its acknowledgement ([`Self::complete_room_entries`]). The
    /// move itself is a GM's summon: out of trade, stall, NPC windows and casting, exempt from entry rules (ROM-004).
    /// `reply` hears the outcome once the move is made or refused.
    pub(super) fn queue_room_entry(
        &mut self,
        character: CharId,
        entry: RoomEntry,
        reply: oneshot::Sender<Result<(), ZoneError>>,
    ) {
        match self.prepare_room_entry(character, entry) {
            Ok(pending) => self.room_entries.push((pending, reply)),
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        }
    }

    fn prepare_room_entry(
        &mut self,
        character: CharId,
        entry: RoomEntry,
    ) -> Result<PendingRoomEntry, ZoneError> {
        let entity = self.entity(character)?;
        if self.room != 0 {
            // Seated already: a room is left before another is entered.
            return Err(ZoneError::Placement);
        }
        if self
            .room_entries
            .iter()
            .any(|(pending, _)| pending.character == character)
        {
            return Err(ZoneError::Placement);
        }
        let rooms = self.simulation.rooms(self.world).ok_or(ZoneError::Placement)?;
        rooms.handle(entry.key).ok_or(ZoneError::Placement)?;
        let map = self.maps.get(&entry.key.zone).ok_or(ZoneError::Placement)?;
        let player = self
            .residents
            .get(&entity)
            .filter(|player| !player.frozen && !player.warping)
            .ok_or(ZoneError::Missing)?;
        let (position, heading) = match entry.at {
            Some((position, heading)) => (
                map.correct_arrival(position, heading)
                    .ok_or(ZoneError::Placement)?,
                heading,
            ),
            None => room_arrival(map, entry.nation).ok_or(ZoneError::Placement)?,
        };
        let return_place = ReturnPlace {
            zone: self.map.server.id,
            position: player.spawn.position,
            heading: player.spawn.heading,
        };
        let row = RoomReturn {
            character,
            run: entry.run,
            event: entry.event,
            room_zone: entry.key.zone,
            room: entry.key.room,
            zone: return_place.zone,
            position: return_place.position,
            heading: return_place.heading,
        };
        let write = self
            .simulation
            .storage
            .store_room_return(self.world, row)
            .map_err(|_| ZoneError::Placement)?;
        // Busy while it waits: no warp or other move starts meanwhile.
        if let Some(player) = self.residents.get_mut(&entity) {
            player.warping = true;
        }
        Ok(PendingRoomEntry {
            character,
            entity,
            entry,
            return_place,
            destination: Placement {
                zone: entry.key.zone,
                position,
                heading,
                room: Some(entry.key.room),
            },
            write,
        })
    }

    /// Q-2669: moves each queued player whose return-place write has been acknowledged; a failed write refuses the
    /// move at no cost.
    pub(super) async fn complete_room_entries(&mut self) {
        #[cfg(feature = "test-hooks")]
        if self.hold_room_entries {
            return;
        }
        let mut waiting = Vec::new();
        for (mut pending, reply) in std::mem::take(&mut self.room_entries) {
            let written = match pending.write.try_recv() {
                Ok(None) => {
                    waiting.push((pending, reply));
                    continue;
                }
                Ok(Some(())) => Ok(()),
                Err(error) => Err(error),
            };
            if let Some(player) = self.residents.get_mut(&pending.entity) {
                player.warping = false;
            }
            let result = match written {
                Ok(()) => self.finish_room_entry(&pending).await,
                Err(error) => {
                    warn!(character = %pending.character, %error, "could not store a room return place");
                    Err(ZoneError::Placement)
                }
            };
            let _ = reply.send(result);
        }
        self.room_entries.extend(waiting);
    }

    async fn finish_room_entry(&mut self, pending: &PendingRoomEntry) -> Result<(), ZoneError> {
        let PendingRoomEntry {
            character,
            entity,
            entry,
            return_place,
            destination,
            ..
        } = *pending;
        let simulation = self.simulation.clone();
        let rooms = simulation.rooms(self.world).ok_or(ZoneError::Placement)?;
        let ready = rooms.handle(entry.key).is_some() && self.entity(character).ok() == Some(entity);
        if ready {
            rooms.set_seat(
                character,
                Seat {
                    key: entry.key,
                    event: entry.event,
                    run: entry.run,
                    nation: entry.nation,
                    return_place,
                    rejoin: entry.rejoin,
                    arriving: true,
                },
            );
        }
        let moved = if ready {
            self.transfer_admitted(
                entity,
                destination,
                EntityDespawnReason::Zone,
                super::ZoneEntry::Free,
                None,
                None,
            )
            .await
        } else {
            Err(ZoneError::Placement)
        };
        if let Err(error) = moved {
            // Nothing moved: the stored location is where the player still stands.
            rooms.take_seat(character);
            self.clear_room_return(character, None);
            return Err(error);
        }
        debug!(%character, room = %entry.key, "moved into an event room");
        Ok(())
    }

    /// ROM-005: settles a seat as its character is admitted here. In its own room the character has arrived; anywhere
    /// else it has left its room (the move out, a GM's summon, or a room that is gone): the stored return goes, where
    /// it stands now is its location, and it hears that its event is over for it (ROM-032, Q-2685).
    pub(super) fn settle_room_seat(&mut self, character: CharId) {
        let Some(rooms) = self.simulation.rooms(self.world) else {
            return;
        };
        let Some(seat) = rooms.seat(character) else {
            return;
        };
        if seat.key == self.key() {
            rooms.arrived(character);
            // ROM-021: entering its playing room again, the player hears the room's state.
            if let Some(message) =
                crate::event_rooms::play::state_on_return(&self.simulation, self.world, seat.key)
                && let Some(player) = self
                    .entity(character)
                    .ok()
                    .and_then(|entity| self.residents.get(&entity))
            {
                player.output.send(Role::World, message);
            }
            return;
        }
        rooms.take_seat(character);
        // ROM-015: a party made for the room is dissolved on the way out.
        if let Some(parties) = self.simulation.parties(self.world) {
            parties.left_room(character);
        }
        let place = self
            .entity(character)
            .ok()
            .and_then(|entity| self.residents.get(&entity))
            .map(|player| (self.map.server.id, player.spawn.position, player.spawn.heading));
        debug!(%character, room = %seat.key, "left its event room");
        self.clear_room_return(character, place);
        // ROM-032 (Q-2685): whoever leaves a room for good hears `none`, `ok` once it has arrived.
        if seat.event != 0
            && let Some(player) = self
                .entity(character)
                .ok()
                .and_then(|entity| self.residents.get(&entity))
        {
            player.output.send(
                Role::World,
                crate::event_rooms::no_phase(seat.event, cs_proto::WkcCode::Ok),
            );
        }
    }

    /// Deletes a character's stored room return without holding the tick (ARCH-081); ordered with its saves.
    fn clear_room_return(&self, character: CharId, place: Option<(cs_storage::ZoneId, [f32; 3], f32)>) {
        match self
            .simulation
            .storage
            .clear_room_return(self.world, character, place)
        {
            Ok(reply) => {
                tokio::spawn(async move {
                    if let Err(error) = reply.await {
                        warn!(%character, %error, "could not clear a room return place");
                    }
                });
            }
            Err(error) => warn!(%character, %error, "could not clear a room return place"),
        }
    }

    /// ROM-022: notes when a player died in an event room, for its respawn time.
    pub(super) fn note_room_death(&mut self, entity: cs_proto::EntityId) {
        if self.room != 0 && self.residents.contains_key(&entity) {
            let now = self.simulation.wars.instant();
            self.room_deaths.insert(entity, now);
        }
    }

    /// ROM-022: where a dead player seated in this room for an event respawns: its team's arrival, once
    /// `respawn_seconds` have passed since its death on the world's clock; every other respawn choice would leave the
    /// room and is not taken. The team's latest stage's `respawn` point replaces the arrival (ROM-024).
    pub(super) fn room_respawn(&self, player: &super::Resident) -> RoomRespawn {
        let Some(seat) = self
            .simulation
            .rooms(self.world)
            .and_then(|rooms| rooms.seat(player.character.id))
            .filter(|seat| seat.key == self.key() && seat.event != 0)
        else {
            return RoomRespawn::NotSeated;
        };
        let wait = self
            .simulation
            .rooms(self.world)
            .and_then(|rooms| rooms.definition(seat.event).map(|definition| definition.respawn))
            .unwrap_or_default();
        let died = self.room_deaths.get(&player.spawn.id).copied();
        let now = self.simulation.wars.instant();
        if died.is_some_and(|died| now.saturating_duration_since(died) < wait) {
            return RoomRespawn::TooEarly;
        }
        let Some((arrival, heading)) = room_arrival(&self.map, seat.nation) else {
            return RoomRespawn::NotSeated;
        };
        // ROM-024: the team's latest stage's `respawn` point replaces its arrival.
        let position = self.stage_respawn(seat.nation).unwrap_or(arrival);
        let Some(host) = self.simulation.zone_at(self.world, self.key()) else {
            return RoomRespawn::NotSeated;
        };
        RoomRespawn::At(Placement::new(self.map.server.id, position, heading), host)
    }

    /// ROM-022 (Q-2677): carries out the kept respawn requests whose `respawn_seconds` are over; a request whose
    /// player left, came back to life or no longer sits in this room is dropped.
    pub(super) async fn tick_room_respawns(&mut self) {
        if self.room_respawn_requests.is_empty() {
            return;
        }
        let mut due = Vec::new();
        let mut requests = std::mem::take(&mut self.room_respawn_requests);
        requests.retain(|&entity| {
            let Some(player) = self.residents.get(&entity).filter(|player| !player.alive()) else {
                return false;
            };
            match self.room_respawn(player) {
                RoomRespawn::TooEarly => true,
                RoomRespawn::At(..) => {
                    due.push(entity);
                    false
                }
                RoomRespawn::NotSeated => false,
            }
        });
        self.room_respawn_requests = requests;
        for entity in due {
            self.respawn(entity).await;
        }
    }

    /// ROM-025, ROM-030: a kill in this event room counts toward its score; a `boss` or `cleared` win decides the room
    /// at once, and striking stops (ROM-032).
    pub(super) fn room_kill_event(&mut self, event: &super::kills::KillEvent) {
        use super::kills::Victim;
        use crate::event_rooms::results;
        if self.room == 0 || self.room_decided {
            return;
        }
        // ROM-024 (Q-2696): the victim's template has been in the room.
        if let Victim::Npc { template, .. } = event.victim {
            self.saw_stage_template(template);
        }
        // ROM-024 `team_kills`: the striker's team killed an NPC of the room.
        if matches!(event.victim, Victim::Npc { .. })
            && let Some(striker) = event.last_striker
        {
            self.count_stage_kill(striker);
        }
        let simulation = self.simulation.clone();
        let Some(rooms) = simulation.rooms(self.world) else {
            return;
        };
        let key = self.key();
        let victim = match event.victim {
            Victim::Player { character, .. } => results::Victim::Player(character),
            Victim::Npc { entity, template, .. } => {
                let boss = rooms
                    .signups()
                    .plays
                    .get(&key)
                    .and_then(|play| rooms.definition(play.event))
                    .map(|definition| definition.boss.clone())
                    .unwrap_or_default();
                let living =
                    self.npcs.entities.values().filter(|npc| {
                        npc.id != entity && npc.alive() && self.companion_owner(npc.id).is_none()
                    });
                let (mut boss_left, mut alive_left) = (false, false);
                for npc in living {
                    alive_left = true;
                    if boss.contains(&npc.template) {
                        boss_left = true;
                        break;
                    }
                }
                // ROM-030 `cleared`: a room with a stage still to fire is not cleared.
                results::Victim::Npc {
                    template,
                    boss_left,
                    alive_left: alive_left || self.stages_left(),
                }
            }
        };
        let now = self.simulation.wars.instant();
        if results::kill(rooms, key, event.last_striker, victim, now) {
            self.room_decided = true;
            debug!(room = %key, "event room decided by a kill");
        }
    }

    /// ROM-010: the `hostility` row of the event this room hosts (it replaces the zone's own); none in room 0.
    pub(super) fn room_hostility(&self) -> Option<u8> {
        (self.room != 0)
            .then(|| crate::event_rooms::play::hostility(&self.simulation, self.world, self.key()))
            .flatten()
    }

    /// ROM-032: picks up a result the war tick decided (time, an empty team, a GM): striking stops.
    pub(super) fn tick_room_result(&mut self) {
        if self.room != 0
            && !self.room_decided
            && crate::event_rooms::results::is_decided(&self.simulation, self.world, self.key())
        {
            self.room_decided = true;
        }
    }

    /// ROM-023: whether a move of a seated player to `destination` leaves its room while the room plays: warps,
    /// return skills and the town command refuse it (`not_allowed`); a GM's moves and the room's own never ask.
    pub(super) fn leaving_refused(&self, character: CharId, destination: &Placement) -> bool {
        self.target_key(destination) != self.key() && self.playing_seat(character)
    }

    /// ROM-023: whether `character` sits in this room for an event that plays now.
    pub(super) fn playing_seat(&self, character: CharId) -> bool {
        self.room != 0
            && self
                .simulation
                .rooms(self.world)
                .and_then(|rooms| rooms.seat(character))
                .is_some_and(|seat| seat.key == self.key() && seat.event != 0)
            && crate::event_rooms::play::in_play(&self.simulation, self.world, self.key())
    }

    /// ROM-004: whether a placement would enter room 0 of a zone that an event with `only_rooms` names, from
    /// anywhere else; the caller refuses it with its own code (a GM's moves never ask).
    pub(super) fn room_zero_closed(&self, destination: &Placement) -> bool {
        let target = self.target_key(destination);
        !target.is_room()
            && target != self.key()
            && self
                .simulation
                .rooms(self.world)
                .is_some_and(|rooms| rooms.only_rooms(target.zone))
    }

    /// ROM-004 (Q-2651): a respawn refused for room 0 of an event zone; the client shows the room code.
    pub(super) fn refuse_room_zero(&self, character: CharId) {
        if let Some(player) = self
            .entity(character)
            .ok()
            .and_then(|entity| self.residents.get(&entity))
        {
            player.output.send(
                Role::World,
                ServerMessage::SystemMessage(SystemMessage {
                    text: "war.room.not_open".into(),
                    args: Vec::new(),
                    style: SystemMessageStyle::Chat,
                }),
            );
        }
    }
}
