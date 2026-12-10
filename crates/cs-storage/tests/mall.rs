//! MCS-050, MCS-061 and MCS-090 across fresh and upgraded databases; the item extras' records
//! (IXS-015, IXS-049, IXS-050) in `extras`.

use std::sync::Arc;

use cs_storage::mall::{Adjustment, Change, Charge, Delivery, Play, Request, Response};
use cs_storage::{
    AccountId, CharId, InventorySlot, ItemHoldings, ItemInstance, ItemLogEntry, ItemLogKind, ItemParty,
    ItemPlace, ItemTransfer, LATEST_SCHEMA_VERSION, MIGRATIONS, ManualClock, SqliteStorage, Storage,
    StorageConfig,
};
use rusqlite::{Connection, params};
use tempfile::tempdir;

#[path = "mall/extras.rs"]
mod extras;

#[test]
fn mcs_090_fresh_and_012_upgrade_preserve_accounts_and_commit_mall_atomically() {
    for version in [0, 12] {
        let dir = tempdir().unwrap();
        let path = dir.path().join("mall.sqlite");
        let conn = Connection::open(&path).unwrap();
        if version != 0 {
            conn.execute_batch(
                "CREATE TABLE schema_migrations (
                 version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);",
            )
            .unwrap();
            for migration in MIGRATIONS.iter().filter(|m| m.version <= version) {
                conn.execute_batch(migration.sql).unwrap();
                conn.execute(
                    "INSERT INTO schema_migrations VALUES (?1, ?2, 0)",
                    params![migration.version, migration.name],
                )
                .unwrap();
            }
            conn.pragma_update(None, "user_version", version).unwrap();
            seed(&conn).unwrap();
        }
        let db =
            SqliteStorage::open_unmigrated(&path, StorageConfig::default(), Arc::new(ManualClock::new(100)))
                .unwrap();
        let report = db.migrate().unwrap();
        assert_eq!(
            (report.from_version, report.to_version),
            (version, LATEST_SCHEMA_VERSION)
        );
        assert_eq!(
            report.applied,
            (version + 1..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>()
        );
        assert_eq!(
            conn.query_row(
                "SELECT name FROM schema_migrations WHERE version = 13",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
            "m13_mall"
        );
        if version == 0 {
            seed(&conn).unwrap();
        }
        let account = AccountId(4);
        let character = CharId(12);
        let snapshot = || match db.mall_request(&Request::Snapshot(account)).unwrap() {
            Response::Snapshot(snapshot) => snapshot,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(snapshot().balance.points, 0);
        assert!(snapshot().purchases.is_empty());
        db.mall_request(&Request::Change(Change {
            account,
            character: None,
            adjustment: Adjustment::Grant(15),
            maximum: 20,
            by: "operator".into(),
            reason: "fixture".into(),
        }))
        .unwrap();
        let item = ItemInstance {
            serial: (1 << 48) + 2,
            item: 7,
            count: 2,
            state: 1,
            expires: Some(200),
            durability: 0,
            props: vec![],
        };
        let delivery = Request::Deliver(Box::new(Delivery {
            account,
            character,
            offer: 9,
            charge: Some(Charge { price: 7, limit: 1 }),
            by: "player".into(),
            transfer: ItemTransfer {
                characters: vec![(
                    character,
                    ItemHoldings {
                        slots: vec![InventorySlot {
                            place: ItemPlace { area: 1, index: 0 },
                            item: item.clone(),
                        }],
                        money: 0,
                        revision: 0,
                    },
                )],
                storage: None,
                quests: Default::default(),
                log: vec![ItemLogEntry {
                    time: 100,
                    kind: ItemLogKind::Mall,
                    item: Some(item.clone()),
                    related_serial: None,
                    from: None,
                    to: Some(ItemParty::Character {
                        id: character,
                        name: "Veteran".into(),
                    }),
                    zone: 1,
                    money: 0,
                }],
            },
        }));
        conn.execute_batch(
            "CREATE TRIGGER refuse_mall_buy BEFORE INSERT ON mall_log WHEN new.kind = 'buy'
             BEGIN SELECT RAISE(ABORT, 'test failure'); END;",
        )
        .unwrap();
        assert!(db.mall_request(&delivery).is_err());
        assert_eq!(snapshot().balance.points, 15);
        assert!(snapshot().purchases.is_empty());
        assert!(
            db.load_character(character)
                .unwrap()
                .unwrap()
                .state
                .inventory
                .is_empty()
        );
        let item_rows = || {
            conn.query_row("SELECT count(*) FROM item_log WHERE kind = 'mall'", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
        };
        assert_eq!(item_rows(), 0);

        conn.execute_batch("DROP TRIGGER refuse_mall_buy;").unwrap();
        assert!(
            matches!(db.mall_request(&delivery).unwrap(), Response::Delivered(balance) if balance.points == 8)
        );
        assert!(matches!(db.mall_request(&delivery).unwrap(), Response::Limit));
        assert_eq!(snapshot().purchases.get(&9), Some(&1));
        let saved = db.load_character(character).unwrap().unwrap();
        assert_eq!(saved.name, "Veteran");
        assert_eq!(saved.state.inventory[0].item, item);
        assert_eq!(item_rows(), 1);
        let audit = conn
            .query_row(
                "SELECT amount, balance, serials FROM mall_log WHERE kind = 'buy'",
                [],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(audit, (-7, 8, format!("[{}]", item.serial)));
        db.mall_request(&Request::Prune(100)).unwrap();
        assert_eq!(
            conn.query_row("SELECT count(*) FROM mall_log", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            2
        );
        db.mall_request(&Request::Prune(101)).unwrap();
        assert_eq!(
            conn.query_row("SELECT count(*) FROM mall_log", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}

fn seed(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "INSERT INTO accounts (id, name, name_folded, password_hash, created_at)
         VALUES (4, 'Account', 'account', '', 1);
         INSERT INTO characters (id, world, account_id, slot, name, name_folded, nation, race, class, created_at, last_saved_at)
         VALUES (12, 1, 4, 0, 'Veteran', 'veteran', 1, 2, 3, 1, 2);",
    )
}

#[test]
fn mcs_090_missing_012_refuses_to_stamp_013() {
    if MIGRATIONS.iter().any(|migration| migration.version == 12) {
        return;
    }
    let dir = tempdir().unwrap();
    let path = dir.path().join("missing-012.sqlite");
    let db = SqliteStorage::open_unmigrated(&path, StorageConfig::default(), Arc::new(ManualClock::new(100)))
        .unwrap();
    assert!(
        db.migrate()
            .unwrap_err()
            .to_string()
            .contains("missing migration 12")
    );
    assert_eq!(db.schema_version().unwrap(), 0);
}

/// MCS-063 (play time): every `interval` minutes in the world grant `points` to the account, at
/// most `daily_maximum` per account per UTC day (0 = no cap) and never above `maximum`; each
/// character keeps its unfinished minutes for the next report, and a new day starts a new cap.
/// Each grant is its own logged change; a report of more than a day, or with no interval, is
/// refused.
#[test]
fn mcs_063_play_time_grants_points_by_interval_with_the_daily_and_balance_caps() {
    let name = format!("mcs_063_play_{}", std::process::id());
    let db = SqliteStorage::open_shared_in_memory(
        &name,
        StorageConfig::default(),
        Arc::new(ManualClock::new(100)),
    )
    .unwrap();
    let raw = Connection::open_with_flags(
        format!("file:{name}?mode=memory&cache=shared"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    )
    .unwrap();
    seed(&raw).unwrap();
    drop(raw);
    let (account, character) = (AccountId(4), CharId(12));
    let play = |day, minutes, daily_maximum, maximum| match db
        .mall_request(&Request::Play(Play {
            account,
            character,
            day,
            minutes,
            interval: 10,
            points: 3,
            daily_maximum,
            maximum,
        }))
        .unwrap()
    {
        Response::Played(changes) => changes
            .into_iter()
            .map(|balance| balance.points)
            .collect::<Vec<_>>(),
        other => panic!("unexpected response: {other:?}"),
    };
    // 25 minutes: two grants, 5 minutes kept; 5 more finish a third interval.
    assert_eq!(play(1, 25, 0, 100), [3, 6]);
    assert_eq!(play(1, 5, 0, 100), [9]);
    // Day 2 with a cap of 4: one full grant, then one unit, then nothing more that day.
    assert_eq!(play(2, 30, 4, 100), [12, 13]);
    assert_eq!(play(2, 10, 4, 100), Vec::<u64>::new());
    // Day 3: the cap starts again; the balance stops at its maximum.
    assert_eq!(play(3, 30, 0, 17), [16, 17]);
    assert_eq!(play(3, 10, 0, 17), Vec::<u64>::new());
    let snapshot = match db.mall_request(&Request::Snapshot(account)).unwrap() {
        Response::Snapshot(snapshot) => snapshot,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(snapshot.balance.points, 17);

    for (minutes, interval) in [(1441, 10), (10, 0)] {
        let refused = db.mall_request(&Request::Play(Play {
            account,
            character,
            day: 3,
            minutes,
            interval,
            points: 3,
            daily_maximum: 0,
            maximum: 100,
        }));
        assert!(refused.is_err(), "{minutes} min every {interval}: {refused:?}");
    }
}
