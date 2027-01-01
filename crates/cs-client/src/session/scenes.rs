//! Client-local event strip and story scene payloads (specs/32, 0x0D20 and 0x1120).

use serde::Deserialize;

use super::messages::{Args, StrId};

pub type WarId = u16;
pub type UtcTime = u64;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Text {
    Str {
        #[serde(deserialize_with = "super::items::read_string_id")]
        id: StrId,
        args: Args,
    },
    Literal {
        text: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StripOp {
    Set,
    Remove,
    Clear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WkcCode {
    Ok,
    NotAllowed,
    NotOpen,
    WrongZone,
    NotFound,
    Offline,
    Dead,
    OtherNation,
    NotLeader,
    NotMember,
    Busy,
    Already,
    Full,
    Level,
    NotEnoughMoney,
    NotEnoughTreasury,
    MoneyLimit,
    TooLong,
    Invalid,
    NoSpace,
    Limit,
    Declined,
    Cancelled,
    NotNominee,
    NotRuler,
    NotSenator,
    TooSoon,
    NoRuler,
    InProgress,
    NotInProgress,
    Password,
    NotReady,
    InParty,
    Nothing,
    Unavailable,
    NotEnoughPoints,
    Failed,
    TooFew,
    Unknown(u8),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StripItem {
    pub key: String,
    pub style: u8,
    pub order: u8,
    pub label: Text,
    pub text: Text,
    pub minutes: Option<u32>,
}
