//! Atomic escrow for arena stakes and bets (WAR-084, Q-1020).

use crate::{CharId, ItemInstance, ItemTransfer, WorldId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub owner: CharId,
    pub asset: Asset,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asset {
    Stake(u64),
    Bet(u8, ItemInstance),
}

#[derive(Debug, Clone)]
pub struct Delivery {
    pub receiver: CharId,
    pub money: u64,
    pub item: Option<ItemInstance>,
}

#[derive(Debug, Clone)]
pub enum Action {
    Take {
        room: u16,
        entries: Vec<Entry>,
        transfer: ItemTransfer,
    },
    Settle {
        room: u16,
        slot: Option<u8>,
        expected: Vec<Entry>,
        transfer: ItemTransfer,
        mail: Vec<Delivery>,
        now: i64,
        expires: i64,
    },
    Recover {
        now: i64,
        expires: i64,
    },
}

#[derive(Debug, Clone)]
pub struct Request {
    pub world: WorldId,
    pub action: Action,
}
