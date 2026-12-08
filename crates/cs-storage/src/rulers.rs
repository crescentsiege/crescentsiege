//! Durable ruler state and the transaction that applies a change (WAR-130).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{CharId, ItemLogEntry, WarPayout, WorldId, ZoneId};

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nation {
    pub ruler: Option<CharId>,
    pub treasury: u64,
    pub fund: u64,
    pub rate: u8,
    pub introduction: String,
    pub term_started: i64,
    pub item_given: bool,
    pub coin: Option<Event>,
    pub experience: Option<Event>,
    pub weather: Option<Weather>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub rate: u8,
    pub until: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Weather {
    pub preset: u16,
    pub intensity: u8,
    pub until: i64,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Election {
    pub nomination: i64,
    pub starts: i64,
    pub ends: i64,
    pub special: bool,
    pub finished: bool,
    pub nominations: BTreeSet<CharId>,
    pub withdrawn: BTreeSet<CharId>,
    pub nominees: Vec<Nominee>,
    pub votes: BTreeMap<CharId, CharId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nominee {
    pub character: CharId,
    pub plan: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Impeachment {
    pub ruler: CharId,
    pub ends: i64,
    pub public: bool,
    pub senators: Vec<CharId>,
    #[serde(default)]
    pub prompted: BTreeSet<CharId>,
    pub senate_votes: BTreeMap<CharId, bool>,
    pub public_votes: BTreeMap<CharId, bool>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapVote {
    pub starts: i64,
    pub votes: BTreeMap<CharId, ZoneId>,
    /// Last completed period with votes and its winning zone.
    #[serde(alias = "pending")]
    pub winner: Option<(i64, ZoneId)>,
    pub counted: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NationRows {
    pub nation: Nation,
    pub election: Option<Election>,
    pub impeachment: Option<Impeachment>,
}

#[derive(Debug, Default)]
pub struct Snapshot {
    pub nations: BTreeMap<u8, NationRows>,
    pub maps: BTreeMap<u16, MapVote>,
}

#[derive(Debug, Default, Clone)]
pub struct Change {
    pub nation: Option<(u8, NationRows)>,
    pub map: Option<(u16, MapVote)>,
    pub payout: Option<WarPayout>,
    pub audit: Vec<ItemLogEntry>,
}

#[derive(Debug, Clone)]
pub enum Request {
    Load(WorldId),
    Commit(WorldId, Box<Change>),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_vote_loads_the_previous_pending_winner() {
        let stored = r#"{"starts":86400,"votes":{},"pending":[0,2],"counted":false}"#;
        let vote: MapVote = serde_json::from_str(stored).unwrap();
        assert_eq!(vote.winner, Some((0, 2)));
    }
}
