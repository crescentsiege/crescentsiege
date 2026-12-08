//! Durable state used by a single event run (NQS-024, NQS-120).

use std::collections::BTreeMap;

use crate::{CharId, CharacterState, InventorySlot, ItemLogEntry, WorldId, ZoneId};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CharacterEvents {
    pub vars: BTreeMap<String, i64>,
    pub quests: BTreeMap<u32, QuestRecord>,
    pub bind: Option<(ZoneId, u16)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestStatus {
    Available,
    Active,
    Ready,
    Done,
}

impl QuestStatus {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "available" => Some(Self::Available),
            "active" => Some(Self::Active),
            "ready" => Some(Self::Ready),
            "done" => Some(Self::Done),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Active => "active",
            Self::Ready => "ready",
            Self::Done => "done",
        }
    }

    pub const fn in_progress(self) -> bool {
        matches!(self, Self::Active | Self::Ready)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuestRecord {
    pub status: QuestStatus,
    pub step: u8,
    pub variant: u8,
    pub counters: [u32; 4],
    pub completions: u32,
    pub started_at: Option<u64>,
    pub completed_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventLog {
    pub event: u32,
    pub tag: String,
    pub values: Vec<i64>,
}

#[derive(Debug)]
pub struct EventCommit {
    pub character: CharId,
    pub world: WorldId,
    pub class: u16,
    pub state: CharacterState,
    pub item_log: Vec<ItemLogEntry>,
    pub script_log: Vec<EventLog>,
    pub world_vars: BTreeMap<String, (Option<i64>, i64)>,
    pub log_days: u16,
    /// A WAR-074 clan share of national points the run gave (NQS-047), written in the same transaction.
    pub clan_change: Option<Box<crate::clans::Change>>,
}

/// Transforms the latest stored journal using the same transaction's inventory and money.
/// Return true when records changed. The storage worker can call this again on retry.
pub type UpdateQuestRecords = dyn Fn(&[InventorySlot], u64, &mut BTreeMap<u32, QuestRecord>) -> bool + Send;
