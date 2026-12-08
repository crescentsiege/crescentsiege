//! Snapshot inputs and results for the world ranking storage task.

use std::collections::BTreeMap;

use crate::{CharId, StatValue, WarStanding, WorldId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Subject {
    Character,
    Clan,
    ClanMember,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Metric {
    Level,
    Experience,
    Stat(u16),
    NationalPoints,
    NationalPointsMonth,
    WarKills(u16),
    WarPoints(u16),
    Points,
    Members,
    Grade,
}

#[derive(Clone, Debug)]
pub struct Definition {
    pub subject: Subject,
    pub score: Metric,
    pub tiebreak: Option<Metric>,
    pub by_nation: bool,
    pub size: u16,
    pub min_score: i64,
    pub exclude_gm: bool,
}

#[derive(Clone, Debug)]
pub struct OnlineValues {
    pub level: u16,
    pub experience: u64,
    pub stats: Vec<StatValue>,
    pub standing: WarStanding,
    pub gm: bool,
}

#[derive(Clone, Debug)]
pub struct Compute {
    pub world: WorldId,
    pub started: i64,
    pub definition: Definition,
    pub month_reset: bool,
    pub online: BTreeMap<CharId, OnlineValues>,
    pub previous: BTreeMap<u64, u16>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub subject: u64,
    pub name: String,
    pub nation: u8,
    pub clan: u32,
    pub place: u16,
    pub score: i64,
    pub change: i32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub computed: i64,
    pub lists: BTreeMap<u8, Vec<Entry>>,
}
