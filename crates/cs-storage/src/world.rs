//! Durable world operations shared by gameplay and GM commands.

use crate::{CharId, WorldId, ZoneId};

pub type VariableChanges = std::collections::BTreeMap<String, (Option<i64>, i64)>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SavedBind {
    pub zone: ZoneId,
    pub id: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VariableScope {
    Character(CharId),
    World(WorldId),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuestRecord {
    pub quest: u32,
    pub status: String,
    pub step: u8,
    pub variant: u8,
    pub counters: [u32; 4],
    pub completions: u32,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
}

#[derive(Clone, Debug)]
pub enum WorldRequest {
    Arena(Box<crate::arena::Request>),
    Clan(Box<crate::clans::Request>),
    Rulers(crate::rulers::Request),
    Rename(Box<Rename>),
    NameHistory(WorldId, NameSubject, u16),
    Social(Box<crate::social::Request>),
    Moderation(crate::moderation::Request),
    ReadState(String),
    WriteState(String, String),
    SaveBind(CharId, SavedBind),
    Variable(VariableScope, String, Option<i64>),
    CommitVariables(WorldId, VariableChanges),
    PruneScriptLog(i64),
    FortuneCount(CharId, i64),
    RecordFortune {
        character: CharId,
        time: i64,
        fortune: u16,
        limit: u8,
    },
    ResetFortune(CharId, i64),
    PruneFortunes(i64),
    Seal(crate::seals::Request),
    Quests(CharId),
    SetQuest(CharId, QuestRecord),
    EditQuest(CharId, u32, QuestEdit),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NameSubject {
    Character(CharId),
    Clan(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NameSource {
    Item { actor: CharId, serial: u64 },
    Gm(CharId),
    Service(CharId),
    Administrator,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NameChangeRecord {
    pub old_name: String,
    pub new_name: String,
    pub time: i64,
    pub source: NameSource,
}

#[derive(Clone, Debug)]
pub struct Rename {
    pub world: WorldId,
    pub subject: NameSubject,
    pub name: String,
    pub payment: Option<crate::social::HoldingsChange>,
    pub clan_hold_seconds: i64,
    pub source: NameSource,
}

#[derive(Clone, Copy, Debug)]
pub enum QuestEdit {
    Status { status: &'static str, step: Option<u8> },
    Counter { index: u8, value: u32 },
    Remove,
}

impl WorldRequest {
    pub(crate) const fn is_write(&self) -> bool {
        if let Self::Seal(request) = self {
            return request.is_write();
        }
        if let Self::Clan(request) = self {
            return request.is_write();
        }
        if let Self::Social(request) = self {
            return request.is_write();
        }
        if let Self::Moderation(request) = self {
            return request.is_write();
        }
        !matches!(
            self,
            Self::Rulers(crate::rulers::Request::Load(_))
                | Self::NameHistory(..)
                | Self::ReadState(_)
                | Self::Variable(_, _, None)
                | Self::Quests(_)
                | Self::FortuneCount(..)
        )
    }
}

#[derive(Debug)]
pub enum WorldResponse {
    Clan(crate::clans::Response),
    Rulers(crate::rulers::Snapshot),
    Renamed(String),
    NameHistory(Vec<NameChangeRecord>),
    NameTaken,
    NameSubjectMissing,
    Social(crate::social::Response),
    Moderation(crate::moderation::Response),
    Done,
    FortuneCount(u32),
    FortuneLimit,
    Seal(crate::seals::Response),
    State(Option<String>),
    Variable(Option<i64>),
    Quests(Vec<QuestRecord>),
    Quest(Option<QuestRecord>),
}

pub fn valid_variable_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'.'))
}
