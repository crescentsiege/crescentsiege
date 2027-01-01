//! Who sits in which event room, and where each returns to (ROM-005).

use cs_storage::ZoneId;

use crate::zone::ZoneKey;

/// Where a player stood when it was moved into a room (ROM-005): stored with the character while it sits there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ReturnPlace {
    pub(crate) zone: ZoneId,
    pub(crate) position: [f32; 3],
    pub(crate) heading: f32,
}

/// A character's place in a room (ROM-005): kept from the move in until the move out, across a disconnect.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Seat {
    pub(crate) key: ZoneKey,
    /// The event (part 2); 0 for a GM's onlooker seat or a room opened without an event.
    pub(crate) event: u16,
    /// The run (part 2); 0 without an event.
    pub(crate) run: u64,
    /// The team's nation; 0 for an onlooker in no team (ROM-041 `room enter`).
    pub(crate) nation: u8,
    pub(crate) return_place: ReturnPlace,
    /// ROM-005: whether a character that loads again goes back into the room while it plays.
    pub(crate) rejoin: bool,
    /// On its way in: the room does not count as empty (ROM-003).
    pub(crate) arriving: bool,
}
