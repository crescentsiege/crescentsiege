//! Shared clan and social payloads from specs/32 (MSG-050 to MSG-054).

use serde::Deserialize;

use super::items::{Name, Pos, read_u64};

pub type ClanId = u32;
pub type ClanName = String;
pub type Text1k = String;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClanRecord {
    pub id: ClanId,
    pub name: ClanName,
    pub nation: u8,
    pub tier: u8,
    pub grade: u8,
    pub ranking: u16,
    #[serde(deserialize_with = "read_u64")]
    pub points: u64,
    pub members: u16,
    pub member_max: u16,
    pub alliance: ClanId,
    pub alliance_leader: bool,
    pub symbol: u16,
    pub notice: Text1k,
    pub method: ClanMethod,
    pub cloak: u16,
    pub cloak_colour: u32,
    pub wins: u32,
    pub losses: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClanMember {
    pub name: Name,
    pub duty: u8,
    pub level: u16,
    pub class: u16,
    pub online: bool,
    /// CSC-025 (Q-2425): UTC seconds of a member's last time in the world, only for a member not online.
    #[serde(default)]
    pub last_online: Option<super::scenes::UtcTime>,
    /// CSC-025 (Q-2425): the member's own note (CSS-050A).
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClanRelation {
    pub clan: ClanId,
    pub kind: ClanRelationKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClanDonation {
    pub name: Name,
    #[serde(deserialize_with = "read_u64")]
    pub donated: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllianceClan {
    pub clan: ClanId,
    pub name: ClanName,
    pub members: u16,
    pub symbol: u16,
    /// CSC-052, CSS-072A (Q-2447): the clan's officers, at most 8.
    #[serde(default)]
    pub officers: Vec<AllianceOfficer>,
}

/// CSC-052, CSS-072A (Q-2447): an officer of an allied clan and its duty.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllianceOfficer {
    pub name: Name,
    pub duty: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FriendEntry {
    pub name: Name,
    pub online: bool,
    pub party: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LetterHead {
    #[serde(deserialize_with = "read_u64")]
    pub id: u64,
    pub kind: LetterKind,
    pub from: Name,
    pub subject: String,
    #[serde(deserialize_with = "read_u64")]
    pub sent: u64,
    #[serde(deserialize_with = "read_u64")]
    pub expires: u64,
    pub read: bool,
    #[serde(deserialize_with = "read_u64")]
    pub money: u64,
    pub item: Option<LetterItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LetterItem {
    pub item: u32,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MailAttachment {
    pub pos: Pos,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RankEntry {
    pub place: u32,
    pub nation: u8,
    pub name: ClanName,
    pub clan: Option<RankClan>,
    pub score: i64,
    pub change: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RankClan {
    pub id: ClanId,
    pub name: ClanName,
    pub symbol: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnRank {
    pub place: u32,
    pub score: i64,
    /// CSC-090A (Q-2432): the places moved since the last computing, as an entry's `change` (CSS-091).
    #[serde(default)]
    pub change: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClanMethod {
    Free,
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClanEventKind {
    Online,
    Offline,
    Joined,
    Left,
    Removed,
    Duty,
    Chief,
    Disbanded,
    Notice,
    Tier,
    PointsUsed,
    Symbol,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClanRelationKind {
    Alliance,
    War,
    Battle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClanWarKind {
    War,
    Battle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClanWarPhase {
    Pending,
    Begun,
    Ended,
    Withdrawn,
    Declined,
    Record,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClanWarResult {
    Won,
    Lost,
    Draw,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LetterKind {
    Player,
    System,
    Notice,
    Returned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomEventKind {
    Joined,
    Left,
    Kicked,
    Closed,
    PasswordSet,
    PasswordCleared,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NameChangeKind {
    Character,
    Clan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NameChangeReason {
    Start,
    Taken,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SocialAction {
    ClanCreate,
    ClanInvite,
    ClanJoin,
    ClanLeave,
    ClanRemove,
    ClanDuty,
    ClanDisband,
    ClanNotice,
    ClanTransfer,
    ClanDonate,
    ClanMethod,
    AllianceInvite,
    AllianceJoin,
    AllianceRemove,
    AllianceLeave,
    SymbolCheck,
    SymbolUpload,
    ClanWar,
    ClanBattle,
    FriendAdd,
    FriendRemove,
    BlockAdd,
    BlockRemove,
    MailSend,
    MailTake,
    MailDelete,
    MailRead,
    RoomCreate,
    RoomEnter,
    RoomLeave,
    RoomPassword,
    RoomKick,
    RoomSay,
    NameChange,
    Ranking,
    /// CSS-072A (Q-2447): a refused alliance notice.
    AllianceNotice,
    Unknown(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SocialCode {
    Ok,
    NotFound,
    Offline,
    Dead,
    OtherNation,
    AlreadyInClan,
    AlreadyAllied,
    NotInClan,
    NotMember,
    NoPermission,
    ClanFull,
    #[serde(rename = "self")]
    SelfTarget,
    Declined,
    WrongZone,
    WrongPlace,
    LevelTooLow,
    NotEnoughMoney,
    MoneyLimit,
    NameTaken,
    NameInvalid,
    TooLong,
    NameTooLong,
    TooSoon,
    Limit,
    Duplicate,
    TooFar,
    Busy,
    NotAllowed,
    TierTooLow,
    PointsTooLow,
    AmountTooHigh,
    AmountTooLow,
    NoTarget,
    InProgress,
    NotInProgress,
    Password,
    Full,
    MailboxFull,
    ItemNotAllowed,
    NoSpace,
    TooHeavy,
    Stale,
    PriceChanged,
    Expired,
    Unavailable,
    Other,
    Unknown(u8),
}
