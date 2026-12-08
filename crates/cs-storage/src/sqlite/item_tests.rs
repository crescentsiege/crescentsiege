//! Item serials, the item log and the item tables (specs/46 ISV-013, ISV-110, ISV-120) on
//! in-memory databases, a manual clock and the real storage task (TST-007).

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::SqliteStorage;
use crate::{
    CharId, CharacterState, ITEM_SERIAL_BLOCK, ItemInstance, ItemLogEntry, ItemLogKind, ItemParty,
    ManualClock, NewCharacter, Storage, StorageConfig, StorageTaskConfig, spawn_storage_task,
};

const NOW: i64 = 1_700_000_000;

/// A fresh shared in-memory database: each open is a "process" on the same data, which lives
/// while any of them is open.
fn shared(clock: &ManualClock) -> impl Fn() -> SqliteStorage {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = format!(
        "cs_storage_item_tests_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let clock = clock.clone();
    move || {
        SqliteStorage::open_shared_in_memory(&name, StorageConfig::default(), Arc::new(clock.clone()))
            .unwrap()
    }
}

/// ISV-013: the serial counter is reserved in blocks of 4,096 through the key-value table
/// (`item_serial_next`), each world with its own counter. A block reserved and never used (a
/// crash before any save) is skipped by the next open, and no reservation repeats a number,
/// across reopenings of the database.
#[test]
fn isv_013_serials_are_reserved_in_blocks_through_the_key_value_table_and_never_repeat() {
    assert_eq!(ITEM_SERIAL_BLOCK, 4096);
    let clock = ManualClock::new(NOW);
    let open = shared(&clock);
    let keeper = open();

    let mut seen = BTreeSet::new();
    let mut reserve = |storage: &SqliteStorage, world| {
        let block = storage.reserve_item_serials(world).unwrap();
        assert_eq!(block.end - block.start, 4096);
        for number in block.clone() {
            assert!(seen.insert((world, number)), "{world}: {number} repeated");
        }
        block
    };
    let first = open();
    assert_eq!(reserve(&first, 0), 1..4097);
    assert_eq!(first.kv_get("item_serial_next").unwrap().as_deref(), Some("4097"));
    assert_eq!(reserve(&first, 0), 4097..8193);
    // Another world counts on its own.
    assert_eq!(reserve(&first, 7), 1..4097);
    // A "crash": the block just reserved is never used, and the next process skips it.
    let lost = reserve(&first, 0);
    drop(first);
    let second = open();
    let next = reserve(&second, 0);
    assert_eq!(next.start, lost.end);
    assert_eq!(reserve(&second, 7), 4097..8193);
    drop(second);
    assert_eq!(
        keeper.kv_get("item_serial_next").unwrap().as_deref(),
        Some("16385")
    );
}

fn entry(kind: ItemLogKind, time: i64, serial: u64) -> ItemLogEntry {
    ItemLogEntry {
        time,
        kind,
        item: Some(ItemInstance {
            serial,
            item: 70,
            count: 3,
            durability: 9,
            state: 2,
            expires: None,
            props: Vec::new(),
        }),
        related_serial: None,
        from: Some(ItemParty::Character {
            id: CharId(5),
            name: "Giver".into(),
        }),
        to: Some(ItemParty::Npc(12)),
        zone: 4,
        money: 250,
    }
}

/// ISV-110: every kind is written to `item_log` through the storage queue with its time, kind,
/// serial, item, count, durability, state, both parties (a character's id and name, or the NPC
/// template), zone and money; the kinds are the spec's list; rows older than the cut-off are
/// deleted and younger ones kept.
#[tokio::test]
async fn isv_110_every_kind_is_logged_through_the_queue_with_its_columns_and_old_rows_pruned() {
    let kinds: Vec<_> = ItemLogKind::ALL.iter().map(|kind| kind.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "buy",
            "sell",
            "pick_up",
            "drop",
            "trade_out",
            "trade_in",
            "store",
            "withdraw",
            "destroy",
            "use",
            "service_in",
            "service_out",
            "repair",
            "expire",
            "script",
            "gm",
            "wear_break",
            "loot_money",
            "party_share",
            "quest",
            "clan",
            "mail",
            "war",
            "skill",
            "stall",
            "mall",
            "seal",
            "unseal",
            "fee",
        ]
    );
    let clock = ManualClock::new(NOW);
    let open = shared(&clock);
    let reader = open();
    let (store, worker) = spawn_storage_task(open(), StorageTaskConfig::default()).unwrap();
    let entries: Vec<_> = ItemLogKind::ALL
        .iter()
        .enumerate()
        .map(|(index, &kind)| entry(kind, NOW - 100 + index as i64, 1000 + index as u64))
        .collect();
    store.append_item_log(entries).unwrap().await.unwrap();

    type Row = (
        i64,
        String,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
        String,
        String,
        i64,
        i64,
    );
    let rows = || -> Vec<Row> {
        reader
            .lock_conn()
            .unwrap()
            .prepare(
                "SELECT time, kind, serial, item, count, durability, state, from_character, from_name,
                        to_context, zone, money
                 FROM item_log ORDER BY id",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                    row.get(10)?,
                    row.get(11)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let logged = rows();
    assert_eq!(logged.len(), kinds.len());
    for (index, (row, kind)) in logged.iter().zip(&kinds).enumerate() {
        let index = index as i64;
        assert_eq!(
            row,
            &(
                NOW - 100 + index,
                (*kind).to_owned(),
                1000 + index,
                70,
                3,
                9,
                2,
                5,
                "Giver".to_owned(),
                "npc:12".to_owned(),
                4,
                250
            )
        );
    }

    // Rows older than the cut-off go; the rest stay.
    store.prune_item_log(NOW - 90).unwrap().await.unwrap();
    let kept = rows();
    assert_eq!(kept.len(), kinds.len() - 10);
    assert!(kept.iter().all(|row| row.0 >= NOW - 90));
    drop(store);
    worker.join().unwrap();
}

/// ISV-120: the item tables and columns: `characters.money`; `inventory` keyed by (character,
/// area, index) with a unique serial index; `storage` and `storage_money` by owner;
/// `service_secrets` (account, service key, hash); `item_log` indexed by time, serial and
/// character; `item_serial_next` in the key-value table. A character's places and money
/// round-trip through them, and one serial cannot be in two places.
#[test]
fn isv_120_item_tables_hold_places_money_storage_secrets_and_the_log() {
    let clock = ManualClock::new(NOW);
    let db = SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(clock.clone())).unwrap();
    {
        let conn = db.lock_conn().unwrap();
        let names = |sql: &str| -> Vec<String> {
            conn.prepare(sql)
                .unwrap()
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        let columns = |table: &str| names(&format!("SELECT name FROM pragma_table_info('{table}')"));
        let has = |table: &str, wanted: &[&str]| {
            let present = columns(table);
            for column in wanted {
                assert!(present.iter().any(|name| name == column), "{table}.{column}");
            }
        };
        has("characters", &["money"]);
        let instance = [
            "serial",
            "item",
            "count",
            "durability",
            "state",
            "expires",
            "props",
        ];
        has("inventory", &["character", "area", "index"]);
        has("inventory", &instance);
        has("storage", &["owner_kind", "owner", "index"]);
        has("storage", &instance);
        has("storage_money", &["owner_kind", "owner", "money"]);
        has("service_secrets", &["account", "service_key", "hash"]);
        has(
            "item_log",
            &[
                "time",
                "kind",
                "serial",
                "item",
                "count",
                "durability",
                "state",
                "from_character",
                "from_name",
                "to_character",
                "to_name",
                "zone",
                "money",
            ],
        );
        let key: Vec<String> =
            names("SELECT name FROM pragma_table_info('inventory') WHERE pk > 0 ORDER BY pk");
        assert_eq!(key, ["character", "area", "index"]);
        let indexes = |table: &str| -> Vec<(String, bool, Vec<String>)> {
            names(&format!("SELECT name FROM pragma_index_list('{table}')"))
                .into_iter()
                .map(|index| {
                    let unique: bool = conn
                        .query_row(
                            &format!("SELECT \"unique\" FROM pragma_index_list('{table}') WHERE name = ?1"),
                            [&index],
                            |row| row.get(0),
                        )
                        .unwrap();
                    let columns = names(&format!("SELECT name FROM pragma_index_info('{index}')"));
                    (index, unique, columns)
                })
                .collect()
        };
        assert!(
            indexes("inventory")
                .iter()
                .any(|(_, unique, columns)| *unique && columns == &["serial"]),
            "{:?}",
            indexes("inventory")
        );
        let log = indexes("item_log");
        for column in ["time", "serial", "from_character", "to_character"] {
            assert!(
                log.iter()
                    .any(|(_, _, columns)| columns.first().map(String::as_str) == Some(column)),
                "item_log index on {column}: {log:?}"
            );
        }
    }

    // A character's places and money round-trip; the counter key is the spec's.
    let hash = crate::password::hash(
        "synthetic password",
        &crate::PasswordHashConfig {
            memory_kib: 64,
            iterations: 1,
            ..crate::PasswordHashConfig::default()
        },
    )
    .unwrap();
    let account = db.create_account("Holder", &hash).unwrap();
    let place = |index: u16, serial: u64| crate::InventorySlot {
        place: crate::ItemPlace { area: 1, index },
        item: ItemInstance {
            serial,
            item: 70,
            count: 2,
            durability: 5,
            state: 1,
            expires: Some(NOW as u64 + 60),
            props: vec![crate::ItemProperty { id: 3, value: -4 }],
        },
    };
    let holder = db
        .create_character(&NewCharacter {
            account_id: account.id,
            world: 0,
            slot: 0,
            name: "Holder".into(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: Vec::new(),
            state: CharacterState {
                zone: 1,
                hp: 1,
                money: 1_234,
                inventory: vec![place(0, 41), place(3, 42)].into(),
                ..CharacterState::default()
            },
        })
        .unwrap();
    let loaded = db.load_character(holder.id).unwrap().unwrap().state;
    assert_eq!(loaded.money, 1_234);
    assert_eq!(&*loaded.inventory, &[place(0, 41), place(3, 42)][..]);
    let mut twice = loaded.clone();
    twice.inventory = vec![place(0, 41), place(1, 41)].into();
    assert!(db.save_character_state(holder.id, &twice).is_err());
    assert_eq!(db.load_character(holder.id).unwrap().unwrap().state, loaded);
    db.reserve_item_serials(0).unwrap();
    assert_eq!(db.kv_get("item_serial_next").unwrap().as_deref(), Some("4097"));
}
