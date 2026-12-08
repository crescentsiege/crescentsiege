//! Shared in-memory types for the item message range (specs/32, MSG-020–024).

use cs_formats::strings::StringId;
use serde::{Deserialize, Deserializer, de::Error};

use super::messages::EntityId;

pub type Name = String;
pub type StrId = StringId;
pub type Args = Vec<String>;
pub type Detail = Option<ItemDetail>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pos {
    pub area: u8,
    pub index: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemInst {
    #[serde(deserialize_with = "super::items::read_u64")]
    pub serial: u64,
    pub item: u32,
    pub count: u32,
    pub durability: u32,
    pub state: u8,
    #[serde(default, deserialize_with = "super::items::read_optional_u64")]
    pub expires: Option<u64>,
    pub props: Vec<ItemProp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemProp {
    pub id: u16,
    pub value: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemSlot {
    pub pos: Pos,
    pub inst: ItemInst,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemDetail {
    #[serde(deserialize_with = "read_string_id")]
    pub text: StrId,
    pub args: Args,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AreaSize {
    pub area: u8,
    pub size: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotChange {
    pub pos: Pos,
    pub inst: Option<ItemInst>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryWeight {
    pub weight: u32,
    pub capacity: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LootEntry {
    pub index: u8,
    pub item: u32,
    pub count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShopEntry {
    pub item: u32,
    pub page: u8,
    pub place: u8,
    #[serde(deserialize_with = "super::items::read_u64")]
    pub price: u64,
    pub stock: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShopGrant {
    pub state: u8,
    pub lifetime: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TradePartner {
    pub id: EntityId,
    pub name: Name,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TradeEntry {
    pub index: u8,
    pub inst: ItemInst,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceInput {
    pub role: u8,
    pub pos: Pos,
    #[serde(deserialize_with = "super::items::read_u64")]
    pub serial: u64,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceItem {
    pub pos: Option<Pos>,
    pub inst: ItemInst,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemCode {
    Ok,
    Stale,
    Busy,
    NotAllowed,
    Requirements,
    TooHeavy,
    NoSpace,
    StackLimit,
    NotEnoughMoney,
    MoneyLimit,
    TooFar,
    Dead,
    Trading,
    Cooldown,
    WrongState,
    NoTarget,
    PriceChanged,
    Declined,
    Failed,
    Unavailable,
    Other,
    Unknown(u8),
}

impl ItemCode {
    pub const fn name(self) -> Option<&'static str> {
        match self {
            Self::Ok => Some("ok"),
            Self::Stale => Some("stale"),
            Self::Busy => Some("busy"),
            Self::NotAllowed => Some("not_allowed"),
            Self::Requirements => Some("requirements"),
            Self::TooHeavy => Some("too_heavy"),
            Self::NoSpace => Some("no_space"),
            Self::StackLimit => Some("stack_limit"),
            Self::NotEnoughMoney => Some("not_enough_money"),
            Self::MoneyLimit => Some("money_limit"),
            Self::TooFar => Some("too_far"),
            Self::Dead => Some("dead"),
            Self::Trading => Some("trading"),
            Self::Cooldown => Some("cooldown"),
            Self::WrongState => Some("wrong_state"),
            Self::NoTarget => Some("no_target"),
            Self::PriceChanged => Some("price_changed"),
            Self::Declined => Some("declined"),
            Self::Failed => Some("failed"),
            Self::Unavailable => Some("unavailable"),
            Self::Other => Some("other"),
            Self::Unknown(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InventoryReason {
    Move,
    PickUp,
    Buy,
    Sell,
    Use,
    Wear,
    Repair,
    Service,
    Trade,
    Storage,
    Script,
    Gm,
    Expire,
    Destroy,
    Drop,
    Other,
    Mail,
    Clan,
    War,
    Quest,
    Skill,
    Fee,
    Companion,
    Stall,
    Mall,
    Seal,
    Unknown(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MoneyPlace {
    Carried,
    Storage,
    Trade,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LootCloseReason {
    Empty,
    Gone,
    TooFar,
    NotAllowed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NpcWindow {
    Menu,
    Shop,
    Repair,
    Storage,
    Service,
    Quests,
    StatReset,
    Warp,
    War,
    SaleBoard,
    Unknown(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TradePhase {
    None,
    Waiting,
    Asked,
    Open,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TradeReason {
    Declined,
    Cancelled,
    Busy,
    Blocked,
    TooFar,
    NotAllowed,
    Failed,
    Done,
    Left,
}

impl TradeReason {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Declined => "declined",
            Self::Cancelled => "cancelled",
            Self::Busy => "busy",
            Self::Blocked => "blocked",
            Self::TooFar => "too_far",
            Self::NotAllowed => "not_allowed",
            Self::Failed => "failed",
            Self::Done => "done",
            Self::Left => "left",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TradeSide {
    Own,
    Partner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceAction {
    Perform,
    Preview,
}

// TOML's integer representation stops at i64::MAX. Fixtures may use a decimal string for
// any u64 field so they can model the full message range.
#[derive(Deserialize)]
#[serde(untagged)]
enum FixtureU64 {
    Integer(u64),
    Decimal(String),
}

impl FixtureU64 {
    fn value<E: Error>(self) -> Result<u64, E> {
        match self {
            Self::Integer(n) => Ok(n),
            Self::Decimal(n) => n.parse().map_err(E::custom),
        }
    }
}

pub(crate) fn read_u64<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    FixtureU64::deserialize(d)?.value()
}

pub(super) fn read_u64_list<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u64>, D::Error> {
    Vec::<FixtureU64>::deserialize(d)?
        .into_iter()
        .map(FixtureU64::value)
        .collect()
}

pub(super) fn read_optional_u64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    Option::<FixtureU64>::deserialize(d)?
        .map(FixtureU64::value)
        .transpose()
}

pub(super) fn read_string_id<'de, D: Deserializer<'de>>(d: D) -> Result<StrId, D::Error> {
    String::deserialize(d)?
        .parse::<StringId>()
        .map_err(D::Error::custom)
}

pub(super) fn read_optional_string_id<'de, D: Deserializer<'de>>(d: D) -> Result<Option<StrId>, D::Error> {
    Option::<String>::deserialize(d)?
        .map(|id| id.parse::<StringId>().map_err(D::Error::custom))
        .transpose()
}
