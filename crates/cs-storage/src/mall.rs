//! Account points and transactional mall delivery (MCS-050, MCS-061, MCS-090).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{AccountId, CharId, ItemTransfer};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Adjustment {
    Grant(u64),
    Take(u64),
    Set(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Balance {
    pub points: u64,
    /// Orders notifications against the snapshot read when a window opens.
    pub sequence: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub balance: Balance,
    pub purchases: BTreeMap<u32, u64>,
}

#[derive(Debug, Clone)]
pub struct Change {
    pub account: AccountId,
    pub character: Option<CharId>,
    pub adjustment: Adjustment,
    pub maximum: u64,
    pub by: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct Play {
    pub account: AccountId,
    pub character: CharId,
    pub day: u32,
    pub minutes: u32,
    pub interval: u32,
    pub points: u32,
    pub daily_maximum: u64,
    pub maximum: u64,
}

#[derive(Debug, Clone)]
pub struct Delivery {
    pub account: AccountId,
    pub character: CharId,
    pub offer: u32,
    pub charge: Option<Charge>,
    pub by: String,
    pub transfer: ItemTransfer,
}

#[derive(Debug, Clone, Copy)]
pub struct Charge {
    pub price: u64,
    pub limit: u32,
}

#[derive(Debug, Clone)]
pub enum Request {
    Snapshot(AccountId),
    Change(Change),
    Play(Play),
    Deliver(Box<Delivery>),
    Prune(i64),
}

#[derive(Debug)]
pub enum Response {
    Snapshot(Snapshot),
    Changed(Balance),
    Played(Vec<Balance>),
    Delivered(Balance),
    Limit,
    NoPoints,
    Pruned,
}
