//! Durable castle state and payments (WAR-100 to WAR-105, WAR-130).

use crate::{CharId, WorldId, clans::Change, social::Letter};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Castle {
    pub id: u8,
    pub owner: Option<u32>,
    pub rates: Vec<u8>,
    pub fee: u64,
    pub collected: u64,
    pub cutoff: Option<i64>,
    pub selected: bool,
    pub scheduled_start: Option<i64>,
    pub roster: Option<(i64, Vec<u32>)>,
    pub applicants: Vec<SiegeApplicant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SiegeApplicant {
    pub clan: u32,
    pub payer: CharId,
    pub chosen: bool,
    pub fee: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct MoneyChange {
    pub character: CharId,
    pub revision: u64,
    pub money: u64,
    pub arrival: Option<(crate::ZoneId, [f32; 3], f32)>,
}

#[derive(Clone, Copy, Debug)]
pub struct CloakPurchase {
    pub buyer: CharId,
    pub clan: u32,
    pub cloak: u16,
    pub colour: u32,
    pub money: u64,
    pub points: u64,
    pub time: i64,
}

#[derive(Debug, Default)]
pub struct CastleCommit {
    pub world: WorldId,
    pub castles: Vec<Castle>,
    pub money: Option<MoneyChange>,
    pub purchase: Option<crate::WarPayout>,
    pub refunds: Vec<Letter>,
    pub clan: Option<Change>,
    pub cloak: Option<CloakPurchase>,
    pub item_log: Vec<crate::ItemLogEntry>,
}
