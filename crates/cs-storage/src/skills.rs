//! Plain character skill records shared by storage and the server (SKS-021, SKS-093).

use std::collections::BTreeMap;

/// Pages with allocated points. The free pool lives in the character's stats.
pub type SkillPoints = BTreeMap<u8, u16>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusTime {
    Untimed,
    /// Milliseconds of online time remaining.
    RemainingMillis(u64),
    /// Unix time in milliseconds.
    EndUtc(i64),
}

impl StatusTime {
    /// Maximum saved remaining time from StatusEntry (specs/32).
    pub const MAX_REMAINING_MS: u64 = 604_800_000;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusInstance<Time = StatusTime> {
    pub status: u16,
    pub skill: Option<u32>,
    pub item: Option<u32>,
    pub beneficial: bool,
    pub time: Time,
    pub mods: Vec<u8>,
    pub form: Option<u32>,
    pub source_name: Option<String>,
    pub extended: bool,
}

impl<Time> StatusInstance<Time> {
    /// Copies the instance with its duration represented in a different time unit.
    pub fn with_time<T>(&self, time: T) -> StatusInstance<T> {
        StatusInstance {
            status: self.status,
            skill: self.skill,
            item: self.item,
            beneficial: self.beneficial,
            time,
            mods: self.mods.clone(),
            form: self.form,
            source_name: self.source_name.clone(),
            extended: self.extended,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CooldownKey {
    Skill(u32),
    Group(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cooldown {
    pub key: CooldownKey,
    /// Unix time in milliseconds.
    pub end_utc: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillTimers {
    pub statuses: Vec<StatusInstance>,
    pub cooldowns: Vec<Cooldown>,
}
