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
    assert_eq!(store.prune_item_log(NOW - 90, 1000).unwrap().await.unwrap(), 10);
    let kept = rows();
    assert_eq!(kept.len(), kinds.len() - 10);
    assert!(kept.iter().all(|row| row.0 >= NOW - 90));
    drop(store);
    worker.join().unwrap();
}

/// ISV-110: a large backlog of rows past `items.log_days` goes in bounded batches, each one
/// storage operation of at most `limit` rows, oldest first; rows younger than the cut-off stay;
/// a write queued behind one batch is done before the next batch is sent, not after the last.
#[tokio::test]
async fn isv_110_a_large_item_log_backlog_is_pruned_in_bounded_batches_oldest_first() {
    const OLD: i64 = 25_000;
    const YOUNG: i64 = 50;
    const BATCH: u32 = 4_000;
    let clock = ManualClock::new(NOW);
    let open = shared(&clock);
    let reader = open();
    let cutoff = NOW - 90 * crate::SECS_PER_DAY;
    // The backlog: one row a second before the cut-off, then the young rows after it.
    reader
        .lock_conn()
        .unwrap()
        .execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1 + ?2)
             INSERT INTO item_log (time, kind, serial, zone, money)
             SELECT CASE WHEN i <= ?1 THEN ?3 - i ELSE ?3 + i END, 'gm', i, 1, 0 FROM n",
            rusqlite::params![OLD, YOUNG, cutoff],
        )
        .unwrap();
    let count = |sql: &str| -> i64 {
        reader
            .lock_conn()
            .unwrap()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(count("SELECT count(*) FROM item_log"), OLD + YOUNG);

    let (store, worker) = spawn_storage_task(open(), StorageTaskConfig::default()).unwrap();
    // The first batch: the 4,000 oldest rows, and nothing younger than them.
    assert_eq!(
        store.prune_item_log(cutoff, BATCH).unwrap().await.unwrap(),
        i64::from(BATCH)
    );
    assert_eq!(
        count("SELECT count(*) FROM item_log"),
        OLD + YOUNG - i64::from(BATCH)
    );
    assert_eq!(
        count("SELECT min(time) FROM item_log"),
        cutoff - OLD + i64::from(BATCH)
    );
    // A write queued behind a batch is done before the next batch is sent.
    let batch = store.prune_item_log(cutoff, BATCH).unwrap();
    let write = store.kv_set("between_batches", "1").unwrap();
    assert_eq!(batch.await.unwrap(), i64::from(BATCH));
    write.await.unwrap();
    assert_eq!(reader.kv_get("between_batches").unwrap().as_deref(), Some("1"));
    assert_eq!(
        count("SELECT count(*) FROM item_log"),
        OLD + YOUNG - 2 * i64::from(BATCH)
    );
    // The rest, batch by batch, until one comes back short.
    let mut batches = vec![i64::from(BATCH); 2];
    loop {
        let deleted = store.prune_item_log(cutoff, BATCH).unwrap().await.unwrap();
        assert!(deleted <= i64::from(BATCH));
        batches.push(deleted);
        if deleted < i64::from(BATCH) {
            break;
        }
    }
    assert_eq!(batches, [4_000, 4_000, 4_000, 4_000, 4_000, 4_000, 1_000]);
    assert_eq!(batches.iter().sum::<i64>(), OLD);
    // Only the rows at or after the cut-off are left, and another pass finds nothing.
    assert_eq!(count("SELECT count(*) FROM item_log"), YOUNG);
    assert_eq!(
        count(&format!("SELECT count(*) FROM item_log WHERE time < {cutoff}")),
        0
    );
    assert_eq!(store.prune_item_log(cutoff, BATCH).unwrap().await.unwrap(), 0);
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

/// An account named `name` with one character of that name in `world`, with 900 money and
/// nothing carried.
fn holder(db: &SqliteStorage, name: &str, world: crate::WorldId) -> (crate::AccountId, CharId) {
    let hash = crate::password::hash(
        "synthetic password",
        &crate::PasswordHashConfig {
            memory_kib: 64,
            iterations: 1,
            ..crate::PasswordHashConfig::default()
        },
    )
    .unwrap();
    let account = db.create_account(name, &hash).unwrap().id;
    let character = db
        .create_character(&NewCharacter {
            account_id: account,
            world,
            slot: 0,
            name: name.into(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: Vec::new(),
            state: CharacterState {
                zone: 1,
                hp: 1,
                money: 900,
                ..CharacterState::default()
            },
        })
        .unwrap()
        .id;
    (account, character)
}

/// A storage place `index` holding two of item 70 with `serial`, expiring at `expires`.
fn stored(index: u16, serial: u64, expires: Option<u64>) -> crate::InventorySlot {
    crate::InventorySlot {
        place: crate::ItemPlace { area: 4, index },
        item: ItemInstance {
            serial,
            item: 70,
            count: 2,
            durability: 9,
            state: 1,
            expires,
            props: vec![
                crate::ItemProperty { id: 3, value: -4 },
                crate::ItemProperty { id: 5, value: 1 },
            ],
        },
    }
}

/// A transfer between `character` (now carrying nothing and `money`, at `revision`) and the
/// storage of `owner`.
fn deposit(
    character: CharId,
    money: u64,
    revision: u64,
    owner: crate::StorageOwner,
    storage: crate::ItemHoldings,
) -> crate::ItemTransfer {
    crate::ItemTransfer {
        characters: vec![(
            character,
            crate::ItemHoldings {
                slots: Vec::new(),
                money,
                revision,
            },
        )],
        storage: Some((owner, storage)),
        log: Vec::new(),
        quests: Default::default(),
    }
}

/// ISV-018 with ISV-070 and ISV-121: storage holds its places and money per account and world
/// (or per character), written with the character in one transfer that must name the revision
/// it read; a read leaves expired instances in place, an opening removes them (one expiring at
/// the opening's second included), logs each as `expire` from the storage in the opening's zone
/// and moves the revision on.
#[test]
fn isv_018_opening_storage_removes_expired_instances_and_logs_each() {
    use crate::{ItemHoldings, StorageOwner};

    let clock = ManualClock::new(NOW);
    let db = SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(clock.clone())).unwrap();
    let (account, character) = holder(&db, "Keeper", 3);
    let owner = StorageOwner::Account(3, account);
    let now = u64::try_from(NOW).unwrap();
    let slots = vec![
        stored(0, 11, None),
        stored(1, 12, Some(now)),
        stored(5, 13, Some(now + 60)),
        stored(6, 14, Some(now - 1)),
    ];
    let holdings = |slots: Vec<crate::InventorySlot>, revision| ItemHoldings {
        slots,
        money: 500,
        revision,
    };
    db.commit_item_transfer(&deposit(character, 400, 0, owner, holdings(slots.clone(), 0)))
        .unwrap();
    // A storage revision that is no longer current refuses the whole transfer.
    assert!(
        db.commit_item_transfer(&deposit(character, 300, 1, owner, holdings(Vec::new(), 0)))
            .is_err()
    );
    let carried = db.load_character(character).unwrap().unwrap();
    assert_eq!((carried.state.money, carried.state.inventory.len()), (400, 0));

    let read = db.load_item_storage(owner, 4).unwrap();
    assert_eq!(read, holdings(slots, 1));
    // Another world's storage of the same account, and a character's storage, are their own.
    for other in [
        StorageOwner::Account(4, account),
        StorageOwner::Character(character),
    ] {
        assert_eq!(
            db.load_item_storage(other, 4).unwrap(),
            ItemHoldings {
                slots: Vec::new(),
                money: 0,
                revision: 0,
            },
            "{other:?}"
        );
    }

    let opened = db.open_item_storage(owner, 4, 21).unwrap();
    assert_eq!(
        opened,
        holdings(vec![stored(0, 11, None), stored(5, 13, Some(now + 60))], 2)
    );
    assert_eq!(db.load_item_storage(owner, 4).unwrap(), opened);
    {
        let conn = db.lock_conn().unwrap();
        let logged: Vec<(i64, String, i64, i64, Option<String>, i64)> = conn
            .prepare("SELECT time, kind, serial, count, from_context, zone FROM item_log ORDER BY serial")
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let from = Some(format!("storage:account:3:{}", account.0));
        assert_eq!(
            logged,
            [
                (NOW, "expire".to_owned(), 12, 2, from.clone(), 21),
                (NOW, "expire".to_owned(), 14, 2, from, 21),
            ]
        );
    }
    // An opening with nothing expired changes nothing.
    assert_eq!(db.open_item_storage(owner, 4, 21).unwrap(), opened);
}

/// REF-020A (Q-1726): a start's `storage` and `storage_gold` seed the inn storage of an account
/// or a character directly: the whole storage is replaced whatever it held, its revision moves
/// on so a session's earlier read is stale, the reader gives the area, no item log row is
/// written, and a missing owner or slots outside ISV-120's bounds change nothing.
#[test]
fn ref_020a_a_start_seeds_the_inn_storage_of_its_owner() {
    use crate::{ItemHoldings, StorageOwner};

    let clock = ManualClock::new(NOW);
    let db = SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(clock.clone())).unwrap();
    let (account, character) = holder(&db, "Seeded", 3);
    let owner = StorageOwner::Account(3, account);
    // Areas given to the seed are not kept: the storage reader names its own.
    let mut elsewhere = stored(7, 22, None);
    elsewhere.place.area = 9;
    db.seed_item_storage(owner, &[stored(0, 21, None), elsewhere], 450)
        .unwrap();
    let seeded = ItemHoldings {
        slots: vec![stored(0, 21, None), stored(7, 22, None)],
        money: 450,
        revision: 1,
    };
    assert_eq!(db.load_item_storage(owner, 4).unwrap(), seeded);
    for other in [
        StorageOwner::Account(4, account),
        StorageOwner::Character(character),
    ] {
        assert_eq!(
            db.load_item_storage(other, 4).unwrap(),
            ItemHoldings::default(),
            "{other:?}"
        );
    }

    // A second seed replaces the first, and a transfer at the revision read before it is stale.
    db.seed_item_storage(owner, &[stored(3, 23, None)], 0).unwrap();
    assert_eq!(
        db.load_item_storage(owner, 4).unwrap(),
        ItemHoldings {
            slots: vec![stored(3, 23, None)],
            money: 0,
            revision: 2,
        }
    );
    assert!(
        db.commit_item_transfer(&deposit(character, 900, 0, owner, seeded))
            .is_err()
    );

    // A character's own storage.
    db.seed_item_storage(StorageOwner::Character(character), &[stored(1, 24, None)], 5)
        .unwrap();
    assert_eq!(
        db.load_item_storage(StorageOwner::Character(character), 4)
            .unwrap(),
        ItemHoldings {
            slots: vec![stored(1, 24, None)],
            money: 5,
            revision: 1,
        }
    );

    // Refusals leave the storage as it was.
    let before = db.load_item_storage(owner, 4).unwrap();
    let mut zero = stored(4, 25, None);
    zero.item.count = 0;
    let refused = [
        db.seed_item_storage(StorageOwner::Account(3, crate::AccountId(9_999)), &[], 1),
        db.seed_item_storage(StorageOwner::Character(CharId(9_999)), &[], 1),
        db.seed_item_storage(owner, &[zero], 1),
        db.seed_item_storage(owner, &[], crate::MAX_ITEM_MONEY + 1),
        // A serial another storage holds.
        db.seed_item_storage(owner, &[stored(4, 24, None)], 1),
    ];
    for (index, result) in refused.into_iter().enumerate() {
        assert!(result.is_err(), "refusal {index}");
    }
    assert_eq!(db.load_item_storage(owner, 4).unwrap(), before);
    let logged: i64 = db
        .lock_conn()
        .unwrap()
        .query_row("SELECT count(*) FROM item_log", [], |row| row.get(0))
        .unwrap();
    assert_eq!(logged, 0);
}

/// ISV-120 with ISV-121: a transfer whose places or money are out of range is refused whole: a
/// place outside the 16 areas or 1,024 indexes, a missing serial or item, a count of 0 or past
/// the stack limit, more than 8 properties or one property twice, or money past the limit.
#[test]
fn isv_120_out_of_range_places_and_money_refuse_the_whole_transfer() {
    use crate::{ItemHoldings, ItemProperty, MAX_ITEM_MONEY, StorageOwner};

    let clock = ManualClock::new(NOW);
    let db = SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(clock.clone())).unwrap();
    let (account, character) = holder(&db, "Keeper", 3);
    let owner = StorageOwner::Account(3, account);
    let commit = |slots: Vec<crate::InventorySlot>, money| {
        db.commit_item_transfer(&deposit(
            character,
            900,
            0,
            owner,
            ItemHoldings {
                slots,
                money,
                revision: 0,
            },
        ))
    };
    let valid = stored(0, 11, None);
    // Each change is made to a second, valid place.
    let changed = |change: &dyn Fn(&mut crate::InventorySlot)| {
        let mut slot = stored(1, 12, None);
        change(&mut slot);
        slot
    };
    let invalid = [
        changed(&|slot| slot.place.area = 16),
        changed(&|slot| slot.place.index = 1024),
        changed(&|slot| slot.item.serial = 0),
        changed(&|slot| slot.item.item = 0),
        changed(&|slot| slot.item.count = 0),
        changed(&|slot| slot.item.count = crate::MAX_ITEM_STACK + 1),
        changed(&|slot| {
            slot.item.props = (0..9).map(|id| ItemProperty { id, value: 1 }).collect();
        }),
        changed(&|slot| slot.item.props.push(ItemProperty { id: 3, value: 7 })),
    ];
    for slot in invalid {
        assert!(commit(vec![valid.clone(), slot.clone()], 0).is_err(), "{slot:?}");
    }
    assert!(commit(Vec::new(), MAX_ITEM_MONEY + 1).is_err());
    let untouched = ItemHoldings {
        slots: Vec::new(),
        money: 0,
        revision: 0,
    };
    assert_eq!(db.load_item_storage(owner, 4).unwrap(), untouched);
    assert_eq!(db.load_character(character).unwrap().unwrap().state.money, 900);

    // The largest values in range are kept.
    let largest = changed(&|slot| {
        slot.place = crate::ItemPlace { area: 4, index: 1023 };
        slot.item.count = crate::MAX_ITEM_STACK;
        slot.item.props = (0..8).map(|id| ItemProperty { id, value: 1 }).collect();
    });
    commit(vec![valid.clone(), largest.clone()], MAX_ITEM_MONEY).unwrap();
    assert_eq!(
        db.load_item_storage(owner, 4).unwrap(),
        ItemHoldings {
            slots: vec![valid.clone(), largest],
            money: MAX_ITEM_MONEY,
            revision: 1,
        }
    );

    // A holder has at most 1,024 places in all: 1,024 across two areas are kept, one more is
    // refused.
    let carried = |count: u16| -> Vec<crate::InventorySlot> {
        (0..count)
            .map(|n| crate::InventorySlot {
                place: crate::ItemPlace {
                    area: 1 + u8::try_from(n / 512).unwrap(),
                    index: n % 512,
                },
                item: ItemInstance {
                    serial: 1000 + u64::from(n),
                    ..valid.item.clone()
                },
            })
            .collect()
    };
    let carry = |count| {
        db.commit_item_transfer(&crate::ItemTransfer {
            characters: vec![(
                character,
                ItemHoldings {
                    slots: carried(count),
                    money: 900,
                    revision: 1,
                },
            )],
            ..deposit(
                character,
                0,
                0,
                StorageOwner::Character(character),
                untouched.clone(),
            )
        })
    };
    assert!(carry(1025).is_err());
    carry(1024).unwrap();
    assert_eq!(
        db.load_character(character)
            .unwrap()
            .unwrap()
            .state
            .inventory
            .len(),
        1024
    );
}

/// ISV-121: a transfer names its ends: two different characters of one world, or one character
/// with its account's storage in its world or its own character storage, or one character with
/// a service; every other shape is refused before anything is written.
#[test]
fn isv_121_a_transfer_between_owners_names_two_ends_of_one_world() {
    use crate::{ItemHoldings, ItemServiceEffects, ItemTransfer, StorageOwner};

    let clock = ManualClock::new(NOW);
    let db = SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(clock.clone())).unwrap();
    let (account, keeper) = holder(&db, "Keeper", 3);
    let (other_account, other) = holder(&db, "Other", 3);
    let (_, abroad) = holder(&db, "Abroad", 4);
    let empty = |revision| ItemHoldings {
        slots: Vec::new(),
        money: 900,
        revision,
    };
    let transfer = |characters: Vec<(CharId, ItemHoldings)>, storage| ItemTransfer {
        characters,
        storage,
        log: Vec::new(),
        quests: Default::default(),
    };
    let refused = [
        transfer(vec![(keeper, empty(0))], None),
        transfer(vec![(keeper, empty(0)), (keeper, empty(0))], None),
        transfer(vec![(keeper, empty(0)), (abroad, empty(0))], None),
        transfer(
            vec![(keeper, empty(0))],
            Some((StorageOwner::Character(other), empty(0))),
        ),
        transfer(
            vec![(keeper, empty(0))],
            Some((StorageOwner::Account(4, account), empty(0))),
        ),
        transfer(
            vec![(keeper, empty(0))],
            Some((StorageOwner::Account(3, other_account), empty(0))),
        ),
        transfer(
            vec![(keeper, empty(0)), (other, empty(0))],
            Some((StorageOwner::Account(3, account), empty(0))),
        ),
        ItemTransfer {
            quests: [(other, Default::default())].into(),
            ..transfer(
                vec![(keeper, empty(0))],
                Some((StorageOwner::Account(3, account), empty(0))),
            )
        },
    ];
    for shape in &refused {
        assert!(db.commit_item_transfer(shape).is_err(), "{shape:?}");
    }
    for id in [keeper, other, abroad] {
        assert_eq!(db.load_character(id).unwrap().unwrap().state.money, 900);
    }

    db.commit_item_transfer(&transfer(vec![(keeper, empty(0)), (other, empty(0))], None))
        .unwrap();
    db.commit_item_transfer(&transfer(
        vec![(keeper, empty(1))],
        Some((StorageOwner::Character(keeper), empty(0))),
    ))
    .unwrap();
    db.commit_item_transfer(&ItemTransfer {
        quests: [(keeper, Default::default())].into(),
        ..transfer(
            vec![(keeper, empty(2))],
            Some((StorageOwner::Account(3, account), empty(0))),
        )
    })
    .unwrap();
    db.commit_item_service(
        &transfer(vec![(abroad, empty(0))], None),
        &ItemServiceEffects::default(),
    )
    .unwrap();
    for (owner, revision) in [
        (StorageOwner::Character(keeper), 1),
        (StorageOwner::Account(3, account), 1),
    ] {
        assert_eq!(db.load_item_storage(owner, 4).unwrap(), empty(revision));
    }
    // Each committed transfer moved its characters' revisions on.
    assert!(
        db.commit_item_transfer(&transfer(vec![(keeper, empty(2)), (other, empty(1))], None))
            .is_err()
    );
    db.commit_item_transfer(&transfer(vec![(keeper, empty(3)), (other, empty(1))], None))
        .unwrap();
}

/// `count` of item 70 with `serial` at carried place `index` (area 1).
fn carried(index: u16, serial: u64, count: u32) -> crate::InventorySlot {
    crate::InventorySlot {
        place: crate::ItemPlace { area: 1, index },
        item: ItemInstance {
            serial,
            item: 70,
            count,
            durability: 0,
            state: 0,
            expires: None,
            props: Vec::new(),
        },
    }
}

fn fast_secret() -> crate::EncodedPasswordHash {
    crate::password::hash(
        "1234",
        &crate::PasswordHashConfig {
            memory_kib: 64,
            iterations: 1,
            ..crate::PasswordHashConfig::default()
        },
    )
    .unwrap()
}

/// IXS-042, IXS-043 and IXS-045: a seal commits only as one character's transfer, without a
/// storage, by a character of the sealed character's account and world other than the sealed
/// one, whose holdings carry exactly one unit of the seal's instance (a release: none of it).
/// Every other shape is refused before anything is written, with the check that refused it.
#[test]
fn ixs_042_043_a_seal_commits_only_from_its_account_with_one_unit_of_its_instance() {
    use crate::seals::{Action, Change};
    use crate::{ItemHoldings, ItemTransfer, StorageError, StorageOwner};

    let clock = ManualClock::new(NOW);
    let db = SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(clock.clone())).unwrap();
    let (account, actor) = holder(&db, "Sealer", 3);
    let target = db
        .create_character(&NewCharacter {
            account_id: account,
            world: 3,
            slot: 1,
            name: "Target".into(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: Vec::new(),
            state: CharacterState {
                zone: 1,
                hp: 1,
                ..CharacterState::default()
            },
        })
        .unwrap()
        .id;
    let (other_account, stranger) = holder(&db, "Stranger", 3);
    let serials = db.reserve_item_serials(3).unwrap().start;
    let (seal_serial, first, second) = (serials, serials + 1, serials + 2);
    let holdings = |slots: Vec<crate::InventorySlot>, revision| ItemHoldings {
        slots,
        money: 900,
        revision,
    };
    let one_unit = |revision| {
        holdings(
            vec![
                carried(0, seal_serial, 1),
                carried(1, first, 1),
                carried(2, second, 1),
            ],
            revision,
        )
    };
    let transfer = |characters, storage| ItemTransfer {
        characters,
        storage,
        log: Vec::new(),
        quests: Default::default(),
    };
    let seal = |account, world, character| Change {
        account,
        world,
        character,
        serial: seal_serial,
        action: Action::Seal {
            name: "Target".into(),
            enrolment: None,
            departure: None,
        },
    };
    let holdings_refused = StorageError::non_retryable("invalid seal transfer holdings");

    let refusals = [
        // The actor seals itself.
        (
            transfer(vec![(actor, one_unit(0))], None),
            seal(account, 3, actor),
            holdings_refused.clone(),
        ),
        // A storage takes part.
        (
            transfer(
                vec![(actor, one_unit(0))],
                Some((StorageOwner::Character(actor), holdings(Vec::new(), 0))),
            ),
            seal(account, 3, target),
            holdings_refused.clone(),
        ),
        // The seal's instance is a stack of two, or missing.
        (
            transfer(
                vec![(
                    actor,
                    holdings(vec![carried(0, seal_serial, 2), carried(1, first, 1)], 0),
                )],
                None,
            ),
            seal(account, 3, target),
            holdings_refused.clone(),
        ),
        (
            transfer(
                vec![(
                    actor,
                    holdings(vec![carried(1, first, 1), carried(2, second, 1)], 0),
                )],
                None,
            ),
            seal(account, 3, target),
            holdings_refused.clone(),
        ),
        // Two characters.
        (
            transfer(
                vec![(actor, one_unit(0)), (stranger, holdings(Vec::new(), 0))],
                None,
            ),
            seal(account, 3, target),
            StorageError::non_retryable("invalid seal transfer endpoint"),
        ),
        // The seal names another world, or another account.
        (
            transfer(vec![(actor, one_unit(0))], None),
            seal(account, 4, target),
            StorageError::non_retryable("invalid seal transfer account"),
        ),
        (
            transfer(vec![(actor, one_unit(0))], None),
            seal(other_account, 3, target),
            StorageError::non_retryable("invalid seal transfer account"),
        ),
    ];
    for (shape, change, refused) in &refusals {
        assert_eq!(
            db.commit_item_seal(shape, change),
            Err(refused.clone()),
            "{shape:?} {change:?}"
        );
    }
    assert!(
        db.load_character(actor)
            .unwrap()
            .unwrap()
            .state
            .inventory
            .is_empty()
    );
    assert_eq!(db.list_characters(account, 3).unwrap().len(), 2);

    db.commit_item_seal(
        &transfer(vec![(actor, one_unit(0))], None),
        &seal(account, 3, target),
    )
    .unwrap();
    let sealed = db.load_character(target).unwrap().unwrap();
    assert_eq!((sealed.account_id, sealed.slot), (None, None));
    assert_eq!(db.list_characters(account, 3).unwrap().len(), 1);

    // A release takes the instance out of the holdings; one that keeps it is refused.
    let release = Change {
        action: Action::Release {
            slot: 1,
            one_nation: false,
        },
        ..seal(account, 3, target)
    };
    assert_eq!(
        db.commit_item_seal(&transfer(vec![(actor, one_unit(1))], None), &release),
        Err(holdings_refused)
    );
    let released = holdings(vec![carried(1, first, 1), carried(2, second, 1)], 1);
    db.commit_item_seal(&transfer(vec![(actor, released)], None), &release)
        .unwrap();
    let back = db.load_character(target).unwrap().unwrap();
    assert_eq!((back.account_id, back.slot), (Some(account), Some(1)));
}

/// ISV-085 with IXS-042: a service's first-use enrolment stores the secret for the account of the
/// character using the service, once: a second enrolment of the key is refused as existing, one
/// for another account is refused, and the stored secret is read back for its account only.
#[test]
fn isv_085_a_service_enrols_its_secret_once_for_the_users_own_account() {
    use crate::{ItemHoldings, ItemServiceEffects, ItemTransfer, ServiceSecret, StorageError};

    let clock = ManualClock::new(NOW);
    let db = SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(clock.clone())).unwrap();
    let (account, user) = holder(&db, "User", 3);
    let (other_account, _) = holder(&db, "Other", 3);
    let secret = fast_secret();
    let service = |owner, revision| {
        (
            ItemTransfer {
                characters: vec![(
                    user,
                    ItemHoldings {
                        slots: Vec::new(),
                        money: 900,
                        revision,
                    },
                )],
                storage: None,
                log: Vec::new(),
                quests: Default::default(),
            },
            ItemServiceEffects {
                enrolment: Some(ServiceSecret {
                    account: owner,
                    key: "char_seal".into(),
                    hash: secret.clone(),
                }),
                ..ItemServiceEffects::default()
            },
        )
    };
    assert_eq!(db.load_service_secret(account, "char_seal").unwrap(), None);

    let (transfer, effects) = service(other_account, 0);
    assert_eq!(
        db.commit_item_service(&transfer, &effects),
        Err(StorageError::non_retryable("invalid service secret owner"))
    );
    assert_eq!(db.load_service_secret(other_account, "char_seal").unwrap(), None);

    let (transfer, effects) = service(account, 0);
    db.commit_item_service(&transfer, &effects).unwrap();
    assert_eq!(
        db.load_service_secret(account, "char_seal").unwrap(),
        Some(secret.clone())
    );
    assert_eq!(db.load_service_secret(account, "other_key").unwrap(), None);
    assert_eq!(db.load_service_secret(other_account, "char_seal").unwrap(), None);

    let (transfer, effects) = service(account, 1);
    assert_eq!(
        db.commit_item_service(&transfer, &effects),
        Err(StorageError::ServiceSecretExists)
    );
    // The refused enrolment wrote nothing: the revision it named is still current.
    let (transfer, _) = service(account, 1);
    db.commit_item_service(&transfer, &ItemServiceEffects::default())
        .unwrap();
}

/// ISV-012 and ISV-015: a place holds a nonzero serial and item number, a count of 1 to the
/// stack limit and distinct properties; a holding that breaks any one of these is refused whole.
#[test]
fn isv_012_015_each_broken_place_rule_refuses_the_holdings() {
    use crate::{ItemHoldings, ItemProperty, ItemTransfer};

    let clock = ManualClock::new(NOW);
    let db = SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(clock.clone())).unwrap();
    let (_, keeper) = holder(&db, "Keeper", 3);
    let (_, other) = holder(&db, "Other", 3);
    let good = carried(0, 7, 1);
    let mut broken = Vec::new();
    for change in [
        |slot: &mut crate::InventorySlot| slot.item.serial = 0,
        |slot: &mut crate::InventorySlot| slot.item.item = 0,
        |slot: &mut crate::InventorySlot| slot.item.count = 0,
        |slot: &mut crate::InventorySlot| slot.item.count = crate::MAX_ITEM_STACK + 1,
        |slot: &mut crate::InventorySlot| {
            slot.item.props = vec![ItemProperty { id: 1, value: 1 }, ItemProperty { id: 1, value: 2 }];
        },
        |slot: &mut crate::InventorySlot| {
            slot.item.props = (0..=8).map(|id| ItemProperty { id, value: 0 }).collect();
        },
    ] {
        let mut slot = good.clone();
        change(&mut slot);
        broken.push(slot);
    }
    for slot in broken {
        let transfer = ItemTransfer {
            characters: vec![
                (
                    keeper,
                    ItemHoldings {
                        slots: vec![slot.clone()],
                        money: 900,
                        revision: 0,
                    },
                ),
                (
                    other,
                    ItemHoldings {
                        slots: Vec::new(),
                        money: 900,
                        revision: 0,
                    },
                ),
            ],
            storage: None,
            log: Vec::new(),
            quests: Default::default(),
        };
        assert!(db.commit_item_transfer(&transfer).is_err(), "{slot:?}");
    }
    assert!(
        db.load_character(keeper)
            .unwrap()
            .unwrap()
            .state
            .inventory
            .is_empty()
    );
}
