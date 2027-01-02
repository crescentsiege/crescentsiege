//! Stored state of one world's wars (WAR-015, WAR-016, WAR-130).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{CharId, WorldId, ZoneId};

/// A gathered character's pending return from a clan battle (WAR-082).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BattleReturn {
    pub character: CharId,
    pub conflict: u64,
    pub arena_zone: ZoneId,
    pub origin_zone: ZoneId,
    pub position: [f32; 3],
    pub heading: f32,
}

/// A character moved into an event room and the place it returns to (ROM-005). While it is stored, character
/// saves leave the stored location alone: it stays the return place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoomReturn {
    pub character: CharId,
    /// The event's run (0 without one).
    pub run: u64,
    /// The event (0 without one).
    pub event: u16,
    /// The zone of the room.
    pub room_zone: ZoneId,
    /// The room, 1 to 250.
    pub room: u16,
    /// The return place.
    pub zone: ZoneId,
    pub position: [f32; 3],
    pub heading: f32,
}

/// Character columns reserved for national standing (WAR-130).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WarStanding {
    pub points: i64,
    pub points_month: i64,
    pub month_period: i32,
    pub title: u16,
    pub standing_flags: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarPhase {
    Closed,
    Open,
    Closing,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarCount {
    pub dead: u32,
    pub kills: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarTally {
    pub nation: u8,
    pub kills: u32,
    pub deaths: u32,
    pub points: i64,
    pub seconds: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarInstance {
    pub war: u16,
    pub state: WarPhase,
    pub opened: i64,
    pub scheduled_end: Option<i64>,
    pub closing_started: Option<i64>,
    pub next_step: u8,
    pub winner: Option<u8>,
    pub counts: BTreeMap<u8, WarCount>,
    pub owners: BTreeMap<u8, u8>,
    pub captures: BTreeMap<u8, u32>,
    pub tallies: BTreeMap<CharId, WarTally>,
    pub progress: WarProgress,
}

/// State introduced after the original instance schema. Older instances start empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WarProgress {
    pub opening_step: usize,
    pub early_end: bool,
    pub flags: BTreeMap<crate::ZoneId, BTreeSet<u32>>,
    pub keepers: BTreeMap<u8, u32>,
    pub losses: BTreeMap<u8, u32>,
    pub crossings: BTreeMap<u8, u8>,
    pub scores: BTreeMap<u8, i32>,
    pub decided_by: Option<String>,
    pub cleared: bool,
    pub waves_started: Option<i64>,
    pub wave_next_row: usize,
    pub wave_remaining: u16,
    pub waves_live: u16,
    pub waves_clear_eligible: bool,
    pub waves_eligibility_lost: bool,
    pub reward_snapshot: Option<Vec<WarReward>>,
    pub reward_cursor: usize,
    pub presence_ms: BTreeMap<CharId, u64>,
    pub commanded_at_deadline: bool,
    pub siege_holder: Option<u32>,
    pub siege_challengers: Vec<u32>,
    pub first_zone: Option<ZoneId>,
    #[serde(skip)]
    pub commanders: BTreeMap<CharId, WarCommander>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarCommander {
    pub clan: u32,
    pub nation: u8,
    pub duty: u8,
    pub previous: u8,
    pub clan_name: String,
    pub name: String,
    pub appointed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarResult {
    pub closed: i64,
    pub cleared: bool,
    pub scores: BTreeMap<u8, i32>,
    pub top_three: BTreeMap<u8, Vec<CharId>>,
}

/// One recipient's rule output, persisted before any recipient is paid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarReward {
    pub character: CharId,
    #[serde(default)]
    pub nation: u8,
    pub points: i32,
    pub money: i64,
    pub items: Vec<WarRewardItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarRewardItem {
    pub item: u32,
    pub count: u32,
    pub unless_held: bool,
}

/// Prepared inventory and balances for the next durable reward cursor.
#[derive(Debug, Clone, PartialEq)]
pub struct WarPayout {
    pub character: CharId,
    pub previous_revision: u64,
    pub previous_points: i64,
    pub clan_change: Option<Box<crate::clans::Change>>,
    pub standing: WarStanding,
    /// Write the visible standing fields, including the report flag.
    pub title_changed: bool,
    pub money: u64,
    pub inventory: Option<Vec<crate::InventorySlot>>,
    pub requires_absent: Vec<u32>,
    /// The character's state in memory the payout was planned from (engine#216), written first in
    /// the payout's transaction at `previous_revision`, so items or stats edited since the last
    /// save are kept with the money the payout writes. `None` for a state read from storage.
    pub pending: Option<Box<crate::CharacterState>>,
}

/// One player's reward at an event room's result (ROM-031): written with a row for its run and character in one
/// transaction, so that it is paid once. The payout is applied as a war reward's (WAR-062).
#[derive(Debug, Clone, PartialEq)]
pub struct RoomRewardCommit {
    pub world: WorldId,
    /// The event's run: unique across restarts.
    pub run: u64,
    pub event: u16,
    pub payout: WarPayout,
}

/// Saves an instance, optionally recording and pruning its result in the same transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct WarCommit {
    pub world: WorldId,
    pub instance: WarInstance,
    pub result: Option<WarResult>,
    pub payout: Option<WarPayout>,
    pub results_kept: u16,
}

#[derive(Debug, Default)]
pub struct WarBoardResult {
    pub heroes: BTreeMap<u8, Vec<WarBoardEntry>>,
    pub kills: BTreeMap<u8, Vec<WarBoardEntry>>,
}

#[derive(Debug)]
pub struct WarBoardEntry {
    pub character: CharId,
    pub name: String,
    pub value: i64,
}

#[derive(Debug, Default)]
pub struct StoredWars {
    pub board_results: BTreeMap<u16, Vec<WarBoardResult>>,
    pub instances: Vec<WarInstance>,
    pub last_winners: BTreeMap<u16, Option<u8>>,
    /// SES-011 (Q-2066): the winner of the world's most recently finished war, of any definition: the result
    /// with the greatest `closed`, ties going to the greater row id. `Some(0)` when that war ended with no
    /// winner (an older war's winner does not stand in for it); `None` when the world has no result yet.
    pub realm_last_winner: Option<u8>,
}

#[cfg(test)]
mod tests {
    use super::WarProgress;

    #[test]
    fn progress_before_waves_loads_with_empty_wave_state() {
        let old =
            serde_json::from_str::<WarProgress>(r#"{"cleared":true,"commanded_at_deadline":true}"#).unwrap();
        assert_eq!(
            old,
            WarProgress {
                cleared: true,
                commanded_at_deadline: true,
                ..WarProgress::default()
            }
        );
    }
}
