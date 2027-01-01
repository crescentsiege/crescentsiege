//! Client-local NPC, quest and party payloads (specs/32, 0x0A00).

use serde::Deserialize;

use super::messages::{Args, CharId, EntityId, Name, StrId, ZoneId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialogStyle {
    Talk,
    Menu,
    Popup,
    Viewer,
    ViewerPick,
    Story,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptKind {
    Number,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialogCloseReason {
    Closed,
    TooFar,
    Dead,
    Timeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatResetCode {
    Ok,
    NotEnoughMoney,
    NothingToReset,
    Equipped,
    Level,
    Class,
    PriceChanged,
    TooFar,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarpSource {
    Object,
    Npc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WarpCode {
    Ok,
    Level,
    LevelRange,
    Money,
    Nation,
    War,
    Siege,
    Points,
    NotAllowed,
    Closed,
    Busy,
    Cooldown,
    TooFar,
    Full,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectService {
    Bind,
    Warp,
    Event,
    Service,
    None,
    Switch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectCode {
    Ok,
    Failed,
    NotAllowed,
    TooFar,
    Nation,
    Busy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestStatus {
    Available,
    Active,
    Done,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestUpdateReason {
    Start,
    Step,
    Ready,
    Unready,
    Complete,
    Abandon,
    Set,
    Gm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestAction {
    Start,
    Check,
    Complete,
    Abandon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestCode {
    Ok,
    NotAllowed,
    WrongState,
    Requirements,
    Level,
    Class,
    Nation,
    TooFar,
    TooMany,
    Cooldown,
    Choose,
    TooHeavy,
    NoSpace,
    MoneyLimit,
    Failed,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestRewardKind {
    Item,
    Money,
    Experience,
    StatPoints,
    SkillPoints,
    NationalPoints,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartyCode {
    Ok,
    Declined,
    Blocked,
    Timeout,
    #[serde(rename = "self")]
    Self_,
    NotFound,
    Busy,
    Pending,
    Full,
    Level,
    Nation,
    Zone,
    Region,
    NotLeader,
    NotMember,
    NotAllowed,
    Other,
    Clan,
    ClanZone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartyRemovedReason {
    Left,
    Kicked,
    Zone,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartyDisbandedReason {
    Leader,
    TooFew,
    LeaderLeft,
    Gm,
    EventOver,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartyLootMode {
    Taker,
    RoundRobin,
    Random,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardQueryKind {
    All,
    Seekers,
    Parties,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardKind {
    Seeker,
    Party,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardAction {
    Register,
    Update,
    Remove,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DialogChoice {
    #[serde(deserialize_with = "super::items::read_string_id")]
    pub label: StrId,
    pub args: Args,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DialogQuest {
    pub quest: u32,
    pub step: u8,
    pub variant: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NpcQuest {
    pub quest: u32,
    pub status: Option<QuestStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WarpEntry {
    pub id: u32,
    #[serde(deserialize_with = "super::items::read_string_id")]
    pub name: StrId,
    #[serde(default, deserialize_with = "super::items::read_optional_string_id")]
    pub notice: Option<StrId>,
    #[serde(deserialize_with = "super::items::read_u64")]
    pub price: u64,
    pub zone: ZoneId,
    pub min_level: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestRecord {
    pub quest: u32,
    pub status: QuestStatus,
    pub step: u8,
    pub variant: u8,
    pub counters: Vec<u32>,
    pub completions: u32,
    #[serde(default, deserialize_with = "super::items::read_optional_u64")]
    pub completed_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestRewardEntry {
    pub kind: QuestRewardKind,
    pub item: u32,
    #[serde(deserialize_with = "super::items::read_u64")]
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    #[serde(deserialize_with = "super::items::read_u64")]
    pub id: CharId,
    pub entity: Option<EntityId>,
    pub name: Name,
    pub leader: bool,
    pub level: u16,
    pub class: u16,
    pub race: u16,
    pub nation: u8,
    pub hp: u32,
    pub hp_max: u32,
    pub mp: u32,
    pub mp_max: u32,
    pub zone: ZoneId,
    pub online: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartyVital {
    #[serde(deserialize_with = "super::items::read_u64")]
    pub member: CharId,
    pub hp: u32,
    pub hp_max: u32,
    pub mp: u32,
    pub mp_max: u32,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartyPosition {
    #[serde(deserialize_with = "super::items::read_u64")]
    pub member: CharId,
    pub zone: ZoneId,
    pub x: f32,
    pub z: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardEntry {
    #[serde(deserialize_with = "super::items::read_u64")]
    pub owner: CharId,
    pub name: Name,
    pub kind: BoardKind,
    pub level: u16,
    pub class: u16,
    pub wanted: u32,
    pub zone: ZoneId,
    pub members: u8,
    pub nation: u8,
    pub message: String,
}
