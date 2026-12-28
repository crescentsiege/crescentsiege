//! Durable clan records and the operations handled by the world storage queue.

use crate::{CharId, CharacterState, ItemLogEntry, WorldId};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Clan {
    pub id: u32,
    pub nation: u8,
    pub name: String,
    pub chief: CharId,
    pub tier: u8,
    pub grade: u8,
    pub ranking: u16,
    pub points: u64,
    pub automatic: bool,
    pub created: i64,
    pub notice: String,
    pub notice_setter: Option<CharId>,
    pub notice_time: Option<i64>,
    pub symbol: ClanSymbol,
    pub alliance: u32,
    pub cloak: u16,
    pub cloak_colour: u32,
    pub wins: u32,
    pub losses: u32,
    pub last_transfer: Option<i64>,
    /// CSS-072A: the notice of the alliance this clan leads, empty for none and for a clan that leads
    /// none. It is stored on the leader's alliance row and goes with the alliance.
    pub alliance_notice: String,
}

impl Clan {
    pub fn new(nation: u8, name: String, chief: CharId, tier: u8, grade: u8, created: i64) -> Self {
        Self {
            id: 0,
            nation,
            name,
            chief,
            tier,
            grade,
            ranking: 0,
            points: 0,
            automatic: false,
            created,
            notice: String::new(),
            notice_setter: None,
            notice_time: None,
            symbol: ClanSymbol::default(),
            alliance: 0,
            cloak: 0,
            cloak_colour: 0,
            wins: 0,
            losses: 0,
            last_transfer: None,
            alliance_notice: String::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ClanSymbol {
    pub version: u16,
    pub width: u8,
    pub height: u8,
    pub pixels: Vec<u8>,
    pub setter: Option<CharId>,
    pub time: Option<i64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Member {
    pub character: CharId,
    pub clan: u32,
    pub name: String,
    pub level: u16,
    pub class: u16,
    pub duty: u8,
    pub joined: i64,
    pub donated: u64,
    pub last_online: i64,
    /// The member's own note (CSS-050A), empty for none; it is kept on the membership row and
    /// goes with it.
    pub note: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PendingKind {
    Removed,
    Disbanded,
    Chief,
}

impl PendingKind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Removed => "clan_removed",
            Self::Disbanded => "clan_disbanded",
            Self::Chief => "clan_chief",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pending {
    pub id: i64,
    pub character: CharId,
    pub kind: PendingKind,
    pub clan_name: String,
    pub time: i64,
}

/// A clan cost taken from a character's money at `revision`. `pending` is the character's state in
/// memory that the cost was checked against (engine#216): money, items or stats edited since the last
/// save are written with the cost, in its transaction, so a cost the live money covers is taken.
#[derive(Clone, Debug)]
pub struct Payment {
    pub revision: u64,
    pub log: ItemLogEntry,
    pub pending: Option<Box<CharacterState>>,
}

/// A change of a character's clan points counter at `revision`; `pending` as in [`Payment`]: the
/// state in memory the change was read from, written first in the same transaction.
#[derive(Clone, Debug)]
pub struct CounterWrite {
    pub character: CharId,
    pub revision: u64,
    pub change: CounterChange,
    pub pending: Option<Box<CharacterState>>,
}

#[derive(Clone, Copy, Debug)]
pub enum CounterChange {
    Stat { id: u16, before: i32, after: i32 },
    NationalPoints { before: i64, after: i64 },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Change {
    pub clan: Clan,
    pub upsert: Vec<Member>,
    pub remove: Vec<CharId>,
    pub pending: Vec<Pending>,
    pub disband: Option<Disband>,
    pub conflict_end: Option<ConflictEnd>,
    pub alliances: Vec<(u32, u32)>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Disband {
    pub time: i64,
    pub hold_until: i64,
}

/// Clan order is preserved from the challenge or the calling subsystem.
#[derive(Clone, Debug)]
pub struct Conflict {
    pub id: u64,
    pub battle: bool,
    pub clans: [u32; 2],
    pub names: [String; 2],
    pub started: i64,
    pub end: Option<ConflictEnd>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    WinA,
    WinB,
    Draw,
}

impl Outcome {
    pub const fn winner(self, clans: [u32; 2]) -> Option<u32> {
        let [a, b] = clans;
        match self {
            Self::WinA => Some(a),
            Self::WinB => Some(b),
            Self::Draw => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConflictEnd {
    pub id: u64,
    pub clans: [u32; 2],
    pub time: i64,
    pub outcome: Outcome,
    pub by_surrender: bool,
}

#[derive(Clone, Debug)]
pub enum Request {
    Load(WorldId),
    Inactive(WorldId, String),
    Restore {
        world: WorldId,
        clan: u32,
        chief: CharId,
        duty: u8,
        now: i64,
        before: i64,
        hold_seconds: i64,
    },
    Create {
        world: WorldId,
        clan: Clan,
        chief: Member,
        payment: Option<Payment>,
    },
    Change {
        actor: Option<CharId>,
        change: Change,
    },
    Donate {
        counter: CounterWrite,
        change: Change,
    },
    Refund {
        actor: Option<CharId>,
        counters: Vec<CounterWrite>,
        change: Change,
    },
    /// A WAR-042 award and its optional CSS-062 share outside a closing-war payout.
    WarPoints(WorldId, Box<crate::WarPayout>),
    Symbol {
        actor: CharId,
        change: Change,
        payment: Payment,
    },
    DeleteCharacter {
        character: CharId,
        change: Change,
    },
    StartConflict {
        world: WorldId,
        conflict: Conflict,
    },
    EndConflict(ConflictEnd),
    ComputeRanking(Box<crate::rankings::Compute>),
    CommitRanking {
        world: WorldId,
        ranking: u8,
        snapshot: crate::rankings::Snapshot,
        clan_changes: Vec<Change>,
    },
    LastOnline(CharId, i64),
    Pending(CharId),
    AckPending(CharId, Vec<i64>),
    Purge {
        world: WorldId,
        now: i64,
        before: i64,
    },
}

impl Request {
    pub(crate) const fn is_write(&self) -> bool {
        !matches!(
            self,
            Self::Load(_) | Self::Inactive(..) | Self::Pending(_) | Self::ComputeRanking(_)
        )
    }

    pub(crate) const fn actor(&self) -> Option<CharId> {
        match self {
            Self::Create { chief, .. } => Some(chief.character),
            Self::Restore { chief, .. } => Some(*chief),
            Self::Change { actor, .. } | Self::Refund { actor, .. } => *actor,
            Self::WarPoints(_, payout) => Some(payout.character),
            Self::Donate { counter, .. } => Some(counter.character),
            Self::DeleteCharacter { character, .. } | Self::Symbol { actor: character, .. } => {
                Some(*character)
            }
            Self::Pending(id) | Self::AckPending(id, _) | Self::LastOnline(id, _) => Some(*id),
            _ => None,
        }
    }

    pub(crate) fn changes_character(&self, mut predicate: impl FnMut(CharId) -> bool) -> bool {
        match self {
            Self::DeleteCharacter { character, change } => {
                predicate(*character)
                    || change.upsert.iter().any(|member| predicate(member.character))
                    || change.remove.iter().copied().any(predicate)
            }
            Self::Change { actor, change } | Self::Refund { actor, change, .. } => {
                actor.is_some_and(&mut predicate)
                    || change.upsert.iter().any(|member| predicate(member.character))
                    || change.remove.iter().copied().any(predicate)
            }
            _ => self.actor().is_some_and(predicate),
        }
    }
}

#[derive(Debug)]
pub enum Response {
    Done,
    Inactive(Option<Box<Clan>>),
    Restored(Box<Clan>, Member),
    NotFound,
    AlreadyInClan,
    Changed(Vec<Pending>),
    CharacterDeleted(crate::DeleteCharacterOutcome, Vec<Pending>),
    Snapshot {
        clans: Vec<Clan>,
        members: Vec<Member>,
        holds: Vec<(String, i64)>,
        active_wars: Vec<Conflict>,
        finished_wars: Vec<Conflict>,
        rankings: std::collections::BTreeMap<u8, crate::rankings::Snapshot>,
    },
    Created(u32),
    Ranking(crate::rankings::Snapshot),
    ConflictStarted(u64),
    InProgress,
    NotInProgress,
    Pending(Vec<Pending>),
    NameTaken,
    Limit,
}
