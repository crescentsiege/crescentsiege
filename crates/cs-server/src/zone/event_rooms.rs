//! A zone's side of event rooms (specs/4H): moving a player into a room with its return place (ROM-005, ROM-014),
//! settling its seat when it arrives anywhere, and room 0 of an event zone refusing ordinary entry (ROM-004).

use cs_proto::{EntityDespawnReason, Role, ServerMessage, SystemMessage, SystemMessageStyle};
use cs_storage::{CharId, RoomReturn};
use tokio::sync::oneshot;
use tracing::{debug, warn};

use super::{Placement, Zone, ZoneError, ZoneKey, ZoneMap};
use crate::event_rooms::{ReturnPlace, Seat};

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
    /// else it has left its room (the move out, a GM's summon, or a room that is gone): the stored return goes, and
    /// where it stands now is its location.
    pub(super) fn settle_room_seat(&mut self, character: CharId) {
        let Some(rooms) = self.simulation.rooms(self.world) else {
            return;
        };
        let Some(seat) = rooms.seat(character) else {
            return;
        };
        if seat.key == self.key() {
            rooms.arrived(character);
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
