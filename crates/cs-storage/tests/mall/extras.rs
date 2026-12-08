//! IXS-015, IXS-042, IXS-043, IXS-045, IXS-049 and IXS-050: the fortune records and the seal
//! links, written by the storage's own writers to a database file and read back.

use std::sync::Arc;

use cs_storage::{
    AccountId, CharId, CharacterState, EncodedPasswordHash, LATEST_SCHEMA_VERSION, MIGRATIONS, ManualClock,
    NewCharacter, PasswordHashConfig, SECS_PER_DAY, SqliteStorage, StatValue, Storage, StorageConfig,
    StorageError, WorldId, password,
};
use rusqlite::Connection;
use tempfile::tempdir;

#[allow(clippy::expect_used, reason = "a test helper: a hash failure fails the test")]
fn fast_hash(pw: &str) -> EncodedPasswordHash {
    let config = PasswordHashConfig {
        memory_kib: 1024,
        iterations: 1,
        parallelism: 1,
        salt_len: 16,
        output_len: 32,
    };
    password::hash(pw, &config).expect("fast hash")
}

fn sample_character(account_id: AccountId, world: WorldId, slot: u8, name: &str) -> NewCharacter {
    NewCharacter {
        account_id,
        world,
        slot,
        name: name.to_owned(),
        nation: 1,
        race: 2,
        class: 3,
        appearance: vec![10, 20, 30],
        state: CharacterState {
            zone: 101,
            position: [12.5, 1.0, -45.25],
            level: 1,
            hp: 100,
            mp: 50,
            stats: vec![StatValue { id: 1, value: 60 }, StatValue { id: 2, value: 55 }],
            money: 250,
            ..CharacterState::default()
        },
    }
}

/// IXS-015 and IXS-050: a draw is recorded per (character, UTC day) with its count, last fortune
/// and time, and survives reopening the file; the day's limit refuses another draw that day and
/// a new UTC day starts at 0; the daily maintenance deletes rows older than 7 days; a reset
/// clears today's draws.
#[test]
fn ixs_015_fortune_draws_count_per_utc_day_survive_reopen_prune_and_reset() {
    use cs_storage::world::{WorldRequest as Request, WorldResponse as Response};

    const DAY: i64 = 40_000;
    let tick = DAY * SECS_PER_DAY - 1;
    let dir = tempdir().unwrap();
    let path = dir.path().join("fortunes.sqlite");
    let db = SqliteStorage::open_default(&path).unwrap();
    let account = db.create_account("Fortune", &fast_hash("password123")).unwrap();
    let character = db
        .create_character(&sample_character(account.id, 1, 0, "Drawing"))
        .unwrap()
        .id;
    let draw = |time, fortune, limit| Request::RecordFortune {
        character,
        time,
        fortune,
        limit,
    };
    // Eight days ago, then the last second of day 39,999.
    assert!(matches!(
        db.world_request(&draw(tick - 8 * SECS_PER_DAY, 2, 1)),
        Ok(Response::FortuneCount(1))
    ));
    assert!(matches!(
        db.world_request(&draw(tick, 3, 1)),
        Ok(Response::FortuneCount(1))
    ));
    drop(db);

    let db = SqliteStorage::open_default(&path).unwrap();
    assert!(matches!(
        db.world_request(&draw(tick, 4, 1)),
        Ok(Response::FortuneLimit)
    ));
    let conn = Connection::open(&path).unwrap();
    let record = conn
        .query_row(
            "SELECT count, last_fortune, last_draw FROM fortune_draws WHERE day = ?1",
            [DAY - 1],
            |row| {
                Ok((
                    row.get::<_, u32>(0)?,
                    row.get::<_, u16>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(record, (1, 3, tick));
    // One second later is a new UTC day.
    assert!(matches!(
        db.world_request(&draw(tick + 1, 4, 1)),
        Ok(Response::FortuneCount(1))
    ));
    let rows = |conn: &Connection| -> i64 {
        conn.query_row("SELECT count(*) FROM fortune_draws", [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(rows(&conn), 3);
    // The daily maintenance on day 40,000 passes its cutoff, today - 7.
    assert!(matches!(
        db.world_request(&Request::PruneFortunes(DAY - 7)),
        Ok(Response::Done)
    ));
    assert_eq!(rows(&conn), 2, "the row eight days old is deleted");
    assert!(matches!(
        db.world_request(&Request::FortuneCount(character, DAY - 1)),
        Ok(Response::FortuneCount(1))
    ));
    assert!(matches!(
        db.world_request(&Request::ResetFortune(character, DAY)),
        Ok(Response::Done)
    ));
    assert!(matches!(
        db.world_request(&Request::FortuneCount(character, DAY)),
        Ok(Response::FortuneCount(0))
    ));
    assert!(matches!(
        db.world_request(&draw(tick + 1, 4, 1)),
        Ok(Response::FortuneCount(1))
    ));
}

#[test]
fn t_ixs_06_07_seal_transfer_rolls_back_and_releases_to_another_account() {
    use cs_storage::{
        InventorySlot, ItemHoldings, ItemInstance, ItemPlace, ItemTransfer, ServiceSecret,
        seals::{Action, Change},
    };

    let dir = tempdir().unwrap();
    let path = dir.path().join("seals.sqlite");
    let db = SqliteStorage::open_default(&path).unwrap();
    let from = db.create_account("Source", &fast_hash("password123")).unwrap().id;
    let to = db
        .create_account("Destination", &fast_hash("password123"))
        .unwrap()
        .id;
    let owner = db
        .create_character(&sample_character(from, 1, 0, "Owner"))
        .unwrap();
    let receiver = db
        .create_character(&sample_character(to, 1, 0, "Receiver"))
        .unwrap();
    let mut input = sample_character(from, 1, 1, "Eligible");
    let item = |serial, id| InventorySlot {
        place: ItemPlace { area: 1, index: 0 },
        item: ItemInstance {
            serial,
            item: id,
            count: 1,
            durability: 7,
            state: 0,
            expires: None,
            props: Vec::new(),
        },
    };
    input.state.money = 411;
    input.state.level = 24;
    input.state.inventory = vec![item(7, 201)].into();
    input.state.skill_points.insert(1, 12);
    let target = db.create_character(&input).unwrap().id;
    db.world_request(&cs_storage::world::WorldRequest::SetQuest(
        target,
        cs_storage::world::QuestRecord {
            quest: 17,
            status: "active".into(),
            step: 2,
            variant: 0,
            counters: [7, 0, 0, 0],
            completions: 0,
            started_at: Some(1),
            completed_at: None,
        },
    ))
    .unwrap();
    let target = db.load_character(target).unwrap().unwrap();
    assert!(target.state.events.quests.contains_key(&17));
    let holdings = |slots, revision| ItemHoldings {
        slots,
        money: 0,
        revision,
    };
    let transfer = |characters| ItemTransfer {
        characters,
        storage: None,
        log: Vec::new(),
        quests: Default::default(),
    };
    let seal = Change {
        account: from,
        world: 1,
        character: target.id,
        serial: 63,
        action: Action::Seal {
            name: target.name.clone(),
            enrolment: Some(ServiceSecret {
                account: from,
                key: "char_seal".to_owned(),
                hash: fast_hash("secret123"),
            }),
            departure: None,
        },
    };
    let make = transfer(vec![(owner.id, holdings(vec![item(63, 202)], 0))]);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER fail_seal BEFORE INSERT ON sealed_items
             BEGIN SELECT RAISE(ABORT, 'synthetic seal failure'); END;",
    )
    .unwrap();
    assert!(db.commit_item_seal(&make, &seal).is_err());
    assert_eq!(db.list_characters(from, 1).unwrap().len(), 2);
    assert!(db.load_service_secret(from, "char_seal").unwrap().is_none());
    assert!(
        db.load_character(owner.id)
            .unwrap()
            .unwrap()
            .state
            .inventory
            .is_empty()
    );
    conn.execute_batch("DROP TRIGGER fail_seal").unwrap();

    db.commit_item_seal(&make, &seal).unwrap();
    assert_eq!(db.list_characters(from, 1).unwrap().len(), 1);
    assert!(!db.name_available(1, "Eligible", 0).unwrap());
    assert!(db.get_character_by_name(1, "Eligible").unwrap().is_none());
    assert!(db.load_service_secret(from, "char_seal").unwrap().is_some());

    db.commit_item_transfer(&transfer(vec![
        (owner.id, holdings(Vec::new(), 1)),
        (receiver.id, holdings(vec![item(63, 202)], 0)),
    ]))
    .unwrap();
    let release = |slot| Change {
        account: to,
        world: 1,
        character: target.id,
        serial: 63,
        action: Action::Release {
            slot,
            one_nation: true,
        },
    };
    let consume = transfer(vec![(receiver.id, holdings(Vec::new(), 1))]);
    assert!(matches!(
        db.commit_item_seal(&consume, &release(0)),
        Err(StorageError::SlotOccupied { .. })
    ));
    assert_eq!(
        db.load_character(receiver.id)
            .unwrap()
            .unwrap()
            .state
            .inventory
            .len(),
        1
    );
    db.commit_item_seal(&consume, &release(1)).unwrap();
    let restored = db.load_character(target.id).unwrap().unwrap();
    assert_eq!((restored.account_id, restored.slot), (Some(to), Some(1)));
    assert_eq!(restored.state, target.state);
}

#[test]
fn t_ixs_08_upgrade_013_and_check_missing_and_unlinked_seals() {
    use cs_storage::{
        seals::{Inconsistency, Request, Response},
        world::{WorldRequest, WorldResponse},
    };
    let dir = tempdir().unwrap();
    let path = dir.path().join("upgrade-013.sqlite");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);",
    ).unwrap();
    for migration in MIGRATIONS.iter().filter(|migration| migration.version <= 13) {
        conn.execute_batch(migration.sql).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations VALUES (?1, ?2, 0)",
            rusqlite::params![migration.version, migration.name],
        )
        .unwrap();
    }
    conn.pragma_update(None, "user_version", 13).unwrap();
    conn.execute_batch(
        "INSERT INTO characters (id, name, name_folded, world, nation, race, class, level, created_at, last_saved_at)
         VALUES (12, 'Veteran', 'veteran', 1, 2, 3, 4, 17, 1, 2), (13, 'Lost', 'lost', 1, 2, 3, 4, 18, 1, 2);",
    ).unwrap();
    let db = SqliteStorage::open_unmigrated(&path, StorageConfig::default(), Arc::new(ManualClock::new(3)))
        .unwrap();
    let report = db.migrate().unwrap();
    assert_eq!(report.applied, (14..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>());
    assert_eq!(db.load_character(CharId(12)).unwrap().unwrap().state.level, 17);
    let account = db
        .create_account("Restore", &fast_hash("password123"))
        .unwrap()
        .id;
    conn.execute_batch(
        "UPDATE characters SET sealed_in = 20 WHERE id = 12;
         INSERT INTO sealed_items (serial, character) VALUES (20, 12), (21, 13);
         INSERT INTO inventory (character, area, \"index\", serial, item, count, durability, state, props)
         VALUES (13, 1, 0, 21, 202, 1, 0, 0, X'');",
    )
    .unwrap();
    let WorldResponse::Seal(Response::Consistency(issues)) =
        db.world_request(&WorldRequest::Seal(Request::Check)).unwrap()
    else {
        unreachable!("seal check")
    };
    assert_eq!(
        issues,
        vec![
            Inconsistency::MissingItem {
                character: CharId(12),
                serial: 20
            },
            Inconsistency::UnlinkedItem {
                character: CharId(13),
                serial: 21
            },
        ]
    );
    let restored = db
        .world_request(&WorldRequest::Seal(Request::Restore {
            character: CharId(12),
            account,
            world: 1,
            slot: 0,
            one_nation: true,
        }))
        .unwrap();
    assert!(matches!(restored, WorldResponse::Seal(Response::Restored(20))));
    assert_eq!(db.list_characters(account, 1).unwrap()[0].id, CharId(12));
}
