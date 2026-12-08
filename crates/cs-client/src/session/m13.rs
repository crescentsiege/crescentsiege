//! Client-local specs/32 companions, stalls and mall, item extras, and sale board.

use serde::Deserialize;

use super::{
    items::{ItemInst, Name, Pos, read_u64},
    messages::CharId,
};
use crate::front::messages::CharacterSummary;

use super::messages::EntityId;

/// Requests that can be sent through the scripted session pending wire support.
/// The existing `MallRequest` and `SealInfoRequest` still use `send_world`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientMessage {
    CompanionCommand {
        seq: u16,
        companion: EntityId,
        command: CompanionCommand,
        stance: Option<Stance>,
        target: Option<EntityId>,
        status: Option<u32>,
    },
    FamiliarFeed {
        seq: u16,
        at: Pos,
        #[serde(deserialize_with = "read_u64")]
        serial: u64,
    },
    FamiliarSpeak {
        message: u32,
    },
    FamiliarLootFilter {
        stackable: bool,
        #[serde(deserialize_with = "read_u64")]
        min_value: u64,
        enabled: bool,
    },
    StallOpen {
        seq: u16,
    },
    StallAdd {
        seq: u16,
        place: u8,
        at: Pos,
        #[serde(deserialize_with = "read_u64")]
        serial: u64,
        count: u32,
        #[serde(deserialize_with = "read_u64")]
        price: u64,
    },
    StallRemove {
        seq: u16,
        place: u8,
    },
    StallStart {
        seq: u16,
        title: String,
    },
    StallClose,
    StallBrowse {
        seq: u16,
        owner: EntityId,
    },
    StallBuy {
        seq: u16,
        owner: EntityId,
        place: u8,
        #[serde(deserialize_with = "read_u64")]
        serial: u64,
        count: u32,
        #[serde(deserialize_with = "read_u64")]
        price: u64,
        to: Option<Pos>,
    },
    StallLeave,
    MallBuy {
        seq: u16,
        offer: u32,
        #[serde(deserialize_with = "read_u64")]
        price: u64,
    },
    MallClose,
    FormChoose {
        seq: u16,
        token: u32,
        row: u32,
    },
    FormChoiceClose {
        token: u32,
        reason: FormChoiceCloseReason,
    },
    FortuneDraw {
        seq: u16,
        token: u32,
        pick: u8,
    },
    FortuneAccept {
        seq: u16,
        token: u32,
    },
    FortuneClose {
        token: u32,
        reason: FortuneCloseReason,
    },
    SealList {
        seq: u16,
        mode: SealMode,
        at: Pos,
        #[serde(deserialize_with = "read_u64")]
        serial: u64,
    },
    SealCharacter {
        seq: u16,
        at: Pos,
        #[serde(deserialize_with = "read_u64")]
        serial: u64,
        #[serde(deserialize_with = "read_u64")]
        character: CharId,
        name: Name,
        code: String,
    },
    UnsealCharacter {
        seq: u16,
        at: Pos,
        #[serde(deserialize_with = "read_u64")]
        serial: u64,
        slot: u8,
    },
    SaleBoardQuery {
        seq: u16,
        kind: SaleKind,
        page: u16,
        open: bool,
    },
    SaleBoardRegister {
        seq: u16,
        kind: SaleKind,
        title: String,
        memo: String,
        #[serde(deserialize_with = "read_u64")]
        price: u64,
    },
    SaleBoardRemove {
        seq: u16,
        kind: SaleKind,
        post: u32,
    },
    SaleBoardTrade {
        seq: u16,
        kind: SaleKind,
        post: u32,
        #[serde(deserialize_with = "read_u64")]
        fee: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stance {
    Assist,
    Protect,
    Loot,
    Hide,
    Guard,
    Hold,
    Watch,
    Formation,
    Rest,
    Unknown(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionCode {
    Ok,
    None,
    Limit,
    TooFar,
    NotAllowed,
    Stance,
    NoSupply,
    Dead,
    Busy,
    Hungry,
    NoTarget,
    Other,
    Unknown(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionGoneReason {
    Dismissed,
    Died,
    Expired,
    Unequipped,
    OwnerDied,
    Zone,
    Replaced,
    Logout,
    Gm,
    Other,
    Unknown(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionCommand {
    Stance,
    Attack,
    Stop,
    Dismiss,
    CancelStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionStanceReason {
    Rule,
    Supply,
    Owner,
    Unknown(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StallState {
    None,
    SettingUp,
    Open,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormChoiceCloseReason {
    Closed,
    Dead,
    Timeout,
    Replaced,
    Unknown(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FortuneCloseReason {
    Closed,
    TooFar,
    Dead,
    Timeout,
    Replaced,
    Unknown(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeatureWindow {
    Preview,
    CharSeal,
    Unknown(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SealMode {
    Seal,
    Unseal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaleKind {
    Buy,
    Sell,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FamiliarRecord {
    #[serde(deserialize_with = "read_u64")]
    pub serial: u64,
    pub kind: u16,
    pub name: Name,
    pub level: u16,
    pub progress: u16,
    pub satiety: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StallPlace {
    pub place: u8,
    pub inst: ItemInst,
    #[serde(deserialize_with = "read_u64")]
    pub price: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StallOwnPlace {
    pub place: u8,
    pub at: Pos,
    #[serde(deserialize_with = "read_u64")]
    pub serial: u64,
    pub count: u32,
    #[serde(deserialize_with = "read_u64")]
    pub price: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MallOffer {
    pub offer: u32,
    pub item: u32,
    pub count: u32,
    #[serde(deserialize_with = "read_u64")]
    pub price: u64,
    pub page: u8,
    pub place: u8,
    pub state: u8,
    pub lifetime: u32,
    pub left: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SealRecord {
    #[serde(deserialize_with = "read_u64")]
    pub serial: u64,
    pub name: Name,
    pub nation: u8,
    pub race: u16,
    pub class: u16,
    pub level: u16,
    pub progress: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SealPlace {
    pub pos: Pos,
    pub item: u32,
    pub count: u32,
    pub durability: u32,
    pub state: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SealCandidate {
    pub slot: u8,
    pub character: Option<CharacterSummary>,
    pub selectable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SealSkillPage {
    pub page: u8,
    pub points: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SalePost {
    pub post: u32,
    #[serde(deserialize_with = "read_u64")]
    pub owner: CharId,
    pub name: Name,
    pub title: String,
    pub memo: String,
    #[serde(deserialize_with = "read_u64")]
    pub price: u64,
}
