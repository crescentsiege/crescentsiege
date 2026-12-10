//! Shared set-up for the storage's library tests: an in-memory database on a manual clock,
//! accounts with a cheap hash, characters through the real writer, and raw reads of the tables
//! a test checks (TST-007).

#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use super::SqliteStorage;
use crate::world::{WorldRequest, WorldResponse};
use crate::{
    AccountId, CharId, CharacterState, ItemInstance, ManualClock, NewCharacter, Storage, StorageConfig,
};

pub(super) const NOW: i64 = 1_700_000_000;
pub(super) const WORLD: u16 = 1;

pub(super) fn store() -> (SqliteStorage, ManualClock) {
    let clock = ManualClock::new(NOW);
    let db = SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(clock.clone())).unwrap();
    (db, clock)
}

pub(super) fn account(db: &SqliteStorage, name: &str) -> AccountId {
    let hash = crate::password::hash(
        "synthetic password",
        &crate::PasswordHashConfig {
            memory_kib: 64,
            iterations: 1,
            ..crate::PasswordHashConfig::default()
        },
    )
    .unwrap();
    db.create_account(name, &hash).unwrap().id
}

/// A level 10 character of `account` in `world`, slot `slot`, with `money`.
pub(super) fn character(
    db: &SqliteStorage,
    account: AccountId,
    world: u16,
    slot: u8,
    name: &str,
    nation: u8,
    money: u64,
) -> CharId {
    db.create_character(&NewCharacter {
        account_id: account,
        world,
        slot,
        name: name.to_owned(),
        nation,
        race: 1,
        class: 2,
        appearance: Vec::new(),
        state: CharacterState {
            zone: 1,
            hp: 10,
            level: 10,
            money,
            ..CharacterState::default()
        },
    })
    .unwrap()
    .id
}

pub(super) fn item(serial: u64, item: u32) -> ItemInstance {
    ItemInstance {
        serial,
        item,
        count: 1,
        durability: 50,
        state: 0,
        expires: None,
        props: Vec::new(),
    }
}

pub(super) fn world(db: &SqliteStorage, request: WorldRequest) -> WorldResponse {
    db.world_request(&request).unwrap()
}

/// One integer column of the first row of `sql`.
pub(super) fn number(db: &SqliteStorage, sql: &str) -> i64 {
    db.lock_conn()
        .unwrap()
        .query_row(sql, [], |row| row.get(0))
        .unwrap()
}

/// One `item_log` row: kind, serial, from context, to context and money.
pub(super) type LogRow = (String, Option<i64>, Option<String>, Option<String>, i64);

/// The `item_log` rows, oldest first.
pub(super) fn item_log(db: &SqliteStorage) -> Vec<LogRow> {
    let conn = db.lock_conn().unwrap();
    let mut stmt = conn
        .prepare("SELECT kind, serial, from_context, to_context, money FROM item_log ORDER BY id")
        .unwrap();
    stmt.query_map([], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
    })
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}
