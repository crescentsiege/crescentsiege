//! Persistent inventory, storage and audit records (ISV-110, ISV-120, ISV-121).

use serde::{Deserialize, Serialize};

use crate::{CharId, ZoneId};

pub const MAX_INVENTORY_PLACES: usize = 1024;
pub const MAX_ITEM_PROPERTIES: usize = 8;
pub const MAX_ITEM_STACK: u32 = 2_147_483_647;
pub const MAX_ITEM_MONEY: u64 = 9_007_199_254_740_991;
pub const ITEM_SERIAL_BLOCK: u64 = 4096;
pub const ITEM_SERIAL_COUNTER_END: u64 = 1 << 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ItemPlace {
    pub area: u8,
    pub index: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemProperty {
    pub id: u16,
    pub value: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemInstance {
    pub serial: u64,
    pub item: u32,
    pub count: u32,
    pub durability: u32,
    pub state: u8,
    pub expires: Option<u64>,
    pub props: Vec<ItemProperty>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventorySlot {
    pub place: ItemPlace,
    pub item: ItemInstance,
}

/// Sorted by place when loaded. Stored with the character or as a complete transfer endpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemHoldings {
    pub slots: Vec<InventorySlot>,
    pub money: u64,
    /// Revision observed before preparing the transfer.
    pub revision: u64,
}

/// Storage owner IDs are scoped by world and account/character kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageOwner {
    Account(crate::WorldId, crate::AccountId),
    Character(CharId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemTransfer {
    /// Complete post-transfer holdings for each affected character.
    pub characters: Vec<(CharId, ItemHoldings)>,
    pub storage: Option<(StorageOwner, ItemHoldings)>,
    pub log: Vec<ItemLogEntry>,
    /// Post-transfer quest records for participants whose readiness changed.
    pub quests: std::collections::BTreeMap<CharId, std::collections::BTreeMap<u32, crate::QuestRecord>>,
}

/// Additional character effects committed with a service's holdings and audit rows.
#[derive(Debug, Default)]
pub struct ItemServiceEffects {
    pub familiar: Option<crate::FamiliarWrite>,
    pub stats: Option<Vec<crate::StatValue>>,
    pub enrolment: Option<ServiceSecret>,
    pub placement: Option<(crate::ZoneId, [f32; 3], f32)>,
}

#[derive(Debug)]
pub struct ServiceSecret {
    pub account: crate::AccountId,
    pub key: String,
    pub hash: crate::EncodedPasswordHash,
}

macro_rules! log_kinds {
    ($($kind:ident => $name:literal),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum ItemLogKind { $($kind),+ }

        impl ItemLogKind {
            pub const ALL: &[Self] = &[$(Self::$kind),+];

            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$kind => $name),+ }
            }
        }
    };
}

log_kinds! {
    Buy => "buy", Sell => "sell", PickUp => "pick_up", Drop => "drop",
    TradeOut => "trade_out", TradeIn => "trade_in", Store => "store", Withdraw => "withdraw",
    Destroy => "destroy", Use => "use", ServiceIn => "service_in", ServiceOut => "service_out",
    Repair => "repair", Expire => "expire", Script => "script", Gm => "gm", WearBreak => "wear_break",
    LootMoney => "loot_money", PartyShare => "party_share", Quest => "quest", Clan => "clan",
    Mail => "mail", War => "war", Skill => "skill", Stall => "stall", Mall => "mall",
    Seal => "seal", Unseal => "unseal", Fee => "fee",
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemParty {
    Character { id: CharId, name: String },
    Npc(u32),
    Bundle(u32),
    Service(u16),
    Storage(StorageOwner),
    SalePost(u64),
    Letter(u64),
    // A castle (specs/4A), by its id: the entry fee's `war` row goes to it (WAR-103, Q-2417).
    Castle(u8),
    Discarded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemLogEntry {
    pub time: i64,
    pub kind: ItemLogKind,
    pub item: Option<ItemInstance>,
    pub related_serial: Option<u64>,
    pub from: Option<ItemParty>,
    pub to: Option<ItemParty>,
    pub zone: ZoneId,
    pub money: u64,
}
