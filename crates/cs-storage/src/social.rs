//! Persistent friends, blocks, whisper preferences and mail (CSS-155).

use crate::{CharId, ItemHoldings, ItemInstance, ItemLogEntry, WorldId};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Contact {
    pub id: CharId,
    pub name: String,
    pub nation: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContactList {
    Friends,
    Blocks,
}

#[derive(Clone, Debug)]
pub struct ContactChange {
    pub owner: CharId,
    pub world: WorldId,
    pub list: ContactList,
    pub name: String,
    pub add: bool,
    pub max: u16,
    pub cross_nation: bool,
    pub now: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LetterKind {
    Player,
    System,
    Notice,
    Returned,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Letter {
    pub id: u64,
    pub receiver: CharId,
    pub sender: Option<CharId>,
    pub sender_name: String,
    pub kind: LetterKind,
    pub subject: String,
    pub text: String,
    pub money: u64,
    pub item: Option<ItemInstance>,
    pub sent: i64,
    pub read: bool,
    pub expires: i64,
}

#[derive(Clone, Debug)]
pub struct MailSend {
    pub letter: Letter,
    pub world: WorldId,
    pub capacity: u16,
    pub system_over_capacity: bool,
    pub blocks_max: u16,
    pub daily_max: u16,
    pub payment: Option<HoldingsChange>,
}

#[derive(Clone, Debug)]
pub struct HoldingsChange {
    pub owner: CharId,
    pub holdings: ItemHoldings,
    pub log: Vec<ItemLogEntry>,
}

#[derive(Clone, Debug)]
pub enum Request {
    Contacts(CharId, ContactList, u16),
    ContactChange(ContactChange),
    WhisperPreference(CharId),
    SetWhisperPreference(CharId, bool),
    Mailbox(CharId),
    MailboxCount(CharId),
    Letter(CharId, u64),
    Send(MailSend),
    Read(CharId, u64, Option<i64>),
    Take {
        id: u64,
        expected: Letter,
        change: HoldingsChange,
        delete_when_empty: bool,
    },
    Delete(CharId, Vec<u64>, bool, i64),
    Expiring(WorldId, i64),
    Expire {
        letter: Letter,
        now: i64,
        returned_until: i64,
        capacity: u16,
    },
}

impl Request {
    pub(crate) const fn actor(&self) -> Option<CharId> {
        match self {
            Self::Contacts(id, ..)
            | Self::WhisperPreference(id)
            | Self::SetWhisperPreference(id, _)
            | Self::Mailbox(id)
            | Self::MailboxCount(id)
            | Self::Letter(id, _)
            | Self::Read(id, ..)
            | Self::Delete(id, ..) => Some(*id),
            Self::ContactChange(change) => Some(change.owner),
            Self::Send(send) => send.letter.sender,
            Self::Take { change, .. } => Some(change.owner),
            Self::Expiring(..) | Self::Expire { .. } => None,
        }
    }

    pub(crate) const fn is_write(&self) -> bool {
        !matches!(
            self,
            Self::Contacts(..)
                | Self::WhisperPreference(_)
                | Self::Mailbox(_)
                | Self::MailboxCount(_)
                | Self::Letter(..)
                | Self::Expiring(..)
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    NotFound,
    SelfTarget,
    Duplicate,
    OtherNation,
    Limit,
    Unavailable,
    MailboxFull,
    NotAllowed,
    TooSoon,
    Stale,
}

#[derive(Debug)]
pub enum Response {
    Refused(Refusal),
    Contacts(Vec<Contact>),
    ContactChanged(Contact, Vec<Contact>),
    WhisperPreference(bool),
    Mailbox(Vec<Letter>),
    MailboxCount(MailboxStatus),
    Letter(Letter),
    Read(Letter, Option<MailboxStatus>),
    Sent(u64, bool, MailboxStatus),
    Taken {
        deleted: bool,
        promoted: bool,
        mailbox: MailboxStatus,
    },
    Deleted {
        promoted: bool,
        mailbox: MailboxStatus,
    },
    Expired(Vec<(CharId, bool)>),
}

#[derive(Clone, Copy, Debug)]
pub struct MailboxStatus {
    pub letters: u16,
    pub unread: u16,
}

impl MailboxStatus {
    pub fn from_letters(letters: &[Letter]) -> Self {
        Self {
            letters: letters.len() as u16,
            unread: letters.iter().filter(|l| !l.read).count() as u16,
        }
    }
}
