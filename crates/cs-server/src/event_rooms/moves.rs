//! Opening a room for a caller and moving players in and out of it (ROM-003, ROM-005, ROM-014, ROM-041).

use cs_storage::{WorldId, ZoneId};

use super::{DEFAULT_ROOM_NUMBERS, RoomError};
use crate::zone::{Placement, RoomEntry, Simulation, ZoneError, ZoneKey, ZoneSession};

/// The room numbers `zone` offers (ROM-002): its server file's, else `numbers` (an event's `rooms`), else the
/// default.
pub(crate) fn numbers(simulation: &Simulation, zone: ZoneId, numbers: Option<u16>) -> u16 {
    simulation
        .data
        .room_numbers(zone)
        .or(numbers)
        .unwrap_or(DEFAULT_ROOM_NUMBERS)
}

/// Numbers and queues a room of `zone` (ROM-003): the lowest free number, or `room` when one is asked for.
pub(crate) fn request(
    simulation: &Simulation,
    world: WorldId,
    zone: ZoneId,
    room: Option<u16>,
) -> Result<ZoneKey, RoomError> {
    let rooms = simulation.rooms(world).ok_or(RoomError::UnknownZone)?;
    if simulation.zone(world, zone).is_none() {
        return Err(RoomError::UnknownZone);
    }
    let numbers = numbers(simulation, zone, None);
    match room {
        Some(room) => rooms.request_number(ZoneKey::new(zone, room), numbers),
        None => rooms.request_open(zone, numbers),
    }
}

/// Moves an online player into a ready room (ROM-014), through the zone it is in, which stores its return place
/// first (ROM-005).
pub(crate) async fn enter(
    simulation: &Simulation,
    world: WorldId,
    player: &ZoneSession,
    entry: RoomEntry,
) -> Result<(), ZoneError> {
    loop {
        let source = player.resident_key().ok_or(ZoneError::Missing)?;
        let zone = simulation.zone_at(world, source).ok_or(ZoneError::Closed)?;
        match zone.enter_room(player.char_id, entry).await {
            // It changed zones meanwhile: ask where it is now.
            Err(ZoneError::Missing) if player.resident_key() != Some(source) => {}
            result => return result,
        }
    }
}

/// Moves everyone out of a room and closes it (ROM-032's move back, ROM-041 `room end`): a seated player to its
/// return place, anyone else (a GM's onlooker without a seat) to room 0 of the zone where it stands. A seated
/// player who is offline goes back to its return place when it loads again (ROM-005).
pub(crate) async fn end(simulation: &Simulation, world: WorldId, key: ZoneKey) -> Result<usize, RoomError> {
    let rooms = simulation.rooms(world).ok_or(RoomError::NotOpen)?;
    if !rooms.is_open(key) {
        return Err(RoomError::NotOpen);
    }
    let mut moved = 0;
    if let Some(handle) = simulation.zone_at(world, key) {
        for player in simulation.world_sessions(world) {
            if player.resident_key() != Some(key) {
                continue;
            }
            let destination = match rooms.seat(player.char_id) {
                Some(seat) if seat.key == key => Placement {
                    zone: seat.return_place.zone,
                    position: seat.return_place.position,
                    heading: seat.return_place.heading,
                    room: Some(0),
                },
                _ => {
                    let state = player.state.borrow();
                    Placement {
                        zone: key.zone,
                        position: state.position,
                        heading: state.heading,
                        room: Some(0),
                    }
                }
            };
            match handle.place_in(player.char_id, destination).await {
                Ok(()) => moved += 1,
                Err(error) => {
                    tracing::warn!(world, room = %key, character = %player.char_id, %error, "could not move a player out of a room");
                }
            }
        }
    }
    super::close(simulation, world, key).await;
    Ok(moved)
}
