//! A running copy of a zone (specs/4H ROM-001): the zone's own ID and its event room number, room 0 being the
//! ordinary zone. Internal to the server: every message carries only the zone's own ID.

use std::fmt;

use cs_storage::ZoneId;

/// One running zone task: `zone` as the client knows it and the event room it hosts (0 = the ordinary zone).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct ZoneKey {
    pub(crate) zone: ZoneId,
    pub(crate) room: u16,
}

impl ZoneKey {
    /// The ordinary copy of `zone` (room 0).
    pub(crate) const fn base(zone: ZoneId) -> Self {
        Self { zone, room: 0 }
    }

    pub(crate) const fn new(zone: ZoneId, room: u16) -> Self {
        Self { zone, room }
    }

    /// Whether this is an event room rather than the ordinary zone.
    pub(crate) const fn is_room(self) -> bool {
        self.room != 0
    }
}

/// `21` for the ordinary zone, `21/3` for its room 3 (ROM-043).
impl fmt::Display for ZoneKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.room == 0 {
            write!(f, "{}", self.zone)
        } else {
            write!(f, "{}/{}", self.zone, self.room)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rom_043_a_key_prints_as_zone_or_zone_slash_room() {
        assert_eq!(ZoneKey::base(21).to_string(), "21");
        assert_eq!(ZoneKey::new(21, 3).to_string(), "21/3");
        assert!(!ZoneKey::base(21).is_room());
        assert!(ZoneKey::new(21, 3).is_room());
    }
}
