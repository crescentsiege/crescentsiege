//! Persistent character seals and their item serials (IXS-040 through IXS-050).

use crate::{AccountId, CharId, ServiceSecret, WorldId};

#[derive(Debug)]
pub struct Change {
    pub account: AccountId,
    pub world: WorldId,
    pub character: CharId,
    pub serial: u64,
    pub action: Action,
}

#[derive(Debug)]
pub enum Action {
    Seal {
        name: String,
        enrolment: Option<ServiceSecret>,
        /// The clan departure planned for the sealed character (specs/49 CSS-157, specs/4E IXS-045):
        /// its removal and, for a chief, the transfer or the disband `clans.chief_leave` chose. It
        /// is written in the seal's transaction, so a sealed character never stays a member and a
        /// sealed chief never stays the chief. `None` for a character in no clan.
        departure: Option<Box<crate::clans::Change>>,
    },
    Release {
        slot: u8,
        one_nation: bool,
    },
}

#[derive(Clone, Debug)]
pub enum Request {
    BySerial(u64),
    List(Option<WorldId>, CharId, u16),
    Restore {
        character: CharId,
        account: AccountId,
        world: WorldId,
        slot: u8,
        one_nation: bool,
    },
    Check,
}

impl Request {
    pub(crate) const fn is_write(&self) -> bool {
        matches!(self, Self::Restore { .. })
    }
}

#[derive(Debug)]
pub enum Response {
    Character(Option<CharId>),
    List(Vec<Listing>),
    Restored(u64),
    Consistency(Vec<Inconsistency>),
}

#[derive(Debug)]
pub struct Listing {
    pub character: CharId,
    pub serial: u64,
    pub name: String,
    pub world: WorldId,
    pub nation: u8,
    pub race: u16,
    pub class: u16,
    pub level: u16,
    pub experience: u64,
    pub location: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Inconsistency {
    MissingItem { character: CharId, serial: u64 },
    UnlinkedItem { character: CharId, serial: u64 },
}
