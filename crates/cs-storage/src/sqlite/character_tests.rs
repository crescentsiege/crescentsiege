//! Character names, deletion, restore and purge (specs/42 CHA-003, CHA-004), and the daily
//! retention of OPS-033, on an in-memory database and a manual clock (TST-007).

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::sync::Arc;

use rusqlite::params;

use super::SqliteStorage;
use crate::{
    AccountId, CharacterRetentionConfig, CharacterState, InventorySlot, ItemInstance, ItemPlace, ManualClock,
    NewCharacter, SECS_PER_DAY, Storage, StorageConfig, StorageError, WorldId,
};

const NOW: i64 = 1_700_000_000;

fn storage(clock: &ManualClock) -> SqliteStorage {
    SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(clock.clone())).unwrap()
}

fn account(storage: &SqliteStorage, name: &str) -> AccountId {
    let hash = crate::password::hash(
        "synthetic password",
        &crate::PasswordHashConfig {
            memory_kib: 64,
            iterations: 1,
            ..crate::PasswordHashConfig::default()
        },
    )
    .unwrap();
    storage.create_account(name, &hash).unwrap().id
}

fn character(account_id: AccountId, world: WorldId, slot: u8, name: &str) -> NewCharacter {
    NewCharacter {
        account_id,
        world,
        slot,
        name: name.to_owned(),
        nation: 1,
        race: 1,
        class: 1,
        appearance: Vec::new(),
        state: CharacterState {
            zone: 1,
            hp: 10,
            ..CharacterState::default()
        },
    }
}

fn slot(area: u8, index: u16, serial: u64, item: u32) -> InventorySlot {
    InventorySlot {
        place: ItemPlace { area, index },
        item: ItemInstance {
            serial,
            item,
            count: 1,
            durability: 0,
            state: 0,
            expires: None,
            props: Vec::new(),
        },
    }
}

/// CHA-003: names are unique per world ignoring case and full Unicode case folding; another
/// world may use the name; a deleted character's name is held for `characters.name_hold_days`
/// (default 7) and is free to anyone else at the end of the hold.
#[test]
fn cha_003_names_unique_per_world_by_case_folding_and_held_after_deletion() {
    assert_eq!(CharacterRetentionConfig::default().name_hold_days, 7);
    let clock = ManualClock::new(NOW);
    let db = storage(&clock);
    let first = account(&db, "First");
    let second = account(&db, "Second");

    let street = db.create_character(&character(first, 1, 0, "Straße")).unwrap();
    db.create_character(&character(first, 1, 1, "ΟΔΟΣ")).unwrap();
    for taken in ["STRASSE", "strasse", "STRAẞE", "οδος", "ΟΔΟς"] {
        assert_eq!(
            db.create_character(&character(second, 1, 0, taken)),
            Err(StorageError::CharacterNameTaken { world: 1 }),
            "{taken}"
        );
        assert!(!db.name_available(1, taken, clock.now()).unwrap(), "{taken}");
    }
    // Another world has its own names.
    assert!(db.name_available(2, "STRASSE", clock.now()).unwrap());
    let elsewhere = db.create_character(&character(second, 2, 0, "STRASSE")).unwrap();
    assert_eq!(elsewhere.world, 2);

    // Deleted: held for seven days against everyone else, under any case.
    let outcome = db.delete_character(street.id).unwrap();
    let until = NOW + 7 * SECS_PER_DAY;
    assert_eq!(outcome.name_held_until, Some(until));
    assert_eq!(
        db.create_character(&character(second, 1, 0, "strasse")),
        Err(StorageError::CharacterNameHeld { world: 1, until })
    );
    clock.set(until - 1);
    assert!(!db.name_available(1, "STRASSE", clock.now()).unwrap());
    assert!(matches!(
        db.create_character(&character(second, 1, 0, "Strasse")),
        Err(StorageError::CharacterNameHeld { world: 1, .. })
    ));
    clock.set(until);
    assert!(db.name_available(1, "STRASSE", clock.now()).unwrap());
    let reused = db.create_character(&character(second, 1, 0, "STRASSE")).unwrap();
    assert_eq!((reused.world, reused.name.as_str()), (1, "STRASSE"));
}

/// CHA-004: deletion marks the character deleted and frees its slot while the row stays; its
/// friend and block entries go on both sides; the records of the familiar items it holds and
/// their places' items go with those items, while its other items stay with the row. An
/// administrator can restore it within `characters.purge_days` (default 30); after that the
/// purge removes the row and a restore is refused.
#[test]
fn cha_004_delete_frees_the_slot_keeps_the_row_and_restores_until_the_purge() {
    assert_eq!(CharacterRetentionConfig::default().purge_days, 30);
    let clock = ManualClock::new(NOW);
    let db = storage(&clock);
    let owner = account(&db, "Owner");
    let other = account(&db, "Other");
    let leaving = db.create_character(&character(owner, 1, 0, "Leaving")).unwrap();
    let friend = db.create_character(&character(other, 1, 0, "Friend")).unwrap();

    // Items: a familiar item (serial 900) with an item in its places, and a plain item.
    let mut state = leaving.state.clone();
    {
        let conn = db.lock_conn().unwrap();
        conn.execute(
            "INSERT INTO familiars (serial, kind, name, name_key, level, experience, satiety, hp, mp,
                                    holder, created_at)
             VALUES (900, 1, 'Swift', 'swift', 1, 0, 10000, 10, 10, ?1, ?2)",
            params![leaving.id.0 as i64, NOW],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO familiar_items (serial, \"index\", item_serial, item, count, durability, state,
                                         expires, props)
             VALUES (900, 0, 950, 7, 1, 0, 0, NULL, x'5b5d')",
            [],
        )
        .unwrap();
        for (character, other) in [(leaving.id, friend.id), (friend.id, leaving.id)] {
            for table in ["friends", "blocks"] {
                conn.execute(
                    &format!("INSERT INTO {table} (character, other, added) VALUES (?1, ?2, 0)"),
                    params![character.0 as i64, other.0 as i64],
                )
                .unwrap();
            }
        }
    }
    state.inventory = vec![slot(1, 0, 900, 600), slot(1, 1, 901, 5)].into();
    db.save_character_state(leaving.id, &state).unwrap();

    let count = |sql: &str| -> i64 {
        db.lock_conn()
            .unwrap()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    };
    let deleted = db.delete_character(leaving.id).unwrap();
    assert_eq!(deleted.deleted_at, NOW);

    // Marked deleted, out of the list, slot free; the row is still there.
    let row = db.load_character(leaving.id).unwrap().unwrap();
    assert!(row.is_deleted());
    assert!(db.list_characters(owner, 1).unwrap().is_empty());
    let taker = db.create_character(&character(owner, 1, 0, "Taker")).unwrap();
    assert_eq!(taker.slot, Some(0));
    // Friends and blocks on both sides, the familiar's record and its places' items, and the
    // familiar item are gone; the plain item stays with the row.
    for table in ["friends", "blocks"] {
        assert_eq!(count(&format!("SELECT count(*) FROM {table}")), 0, "{table}");
    }
    assert_eq!(count("SELECT count(*) FROM familiars"), 0);
    assert_eq!(count("SELECT count(*) FROM familiar_items"), 0);
    let kept: Vec<u64> = row.state.inventory.iter().map(|slot| slot.item.serial).collect();
    assert_eq!(kept, [901]);

    // Restorable up to the purge time (into a free slot when its own is taken).
    clock.advance_days(29);
    assert_eq!(
        db.restore_character(leaving.id, None),
        Err(StorageError::SlotOccupied { slot: 0 })
    );
    let restored = db.restore_character(leaving.id, Some(2)).unwrap();
    assert!(!restored.is_deleted());
    assert_eq!((restored.slot, restored.name.as_str()), (Some(2), "Leaving"));

    // Deleted again: after 30 days the purge removes it and nothing restores it.
    db.delete_character(leaving.id).unwrap();
    clock.advance_days(30);
    assert_eq!(
        db.restore_character(leaving.id, None),
        Err(StorageError::CharacterPurgeExpired)
    );
    db.purge_expired(u32::MAX).unwrap();
    assert!(db.load_character(leaving.id).unwrap().is_none());
    assert_eq!(
        db.restore_character(leaving.id, None),
        Err(StorageError::CharacterNotFound)
    );
    assert!(db.load_character(friend.id).unwrap().is_some());
}

/// CHA-008: a rename passes CHA-003 (a name in use or held by someone else is refused, under
/// case folding), holds the old name for `characters.name_hold_days` against everyone but the
/// renamed character, and is logged in `name_changes` with its source.
#[test]
fn cha_008_rename_checks_names_holds_the_old_one_and_is_logged() {
    let clock = ManualClock::new(NOW);
    let db = storage(&clock);
    let first = account(&db, "First");
    let second = account(&db, "Second");
    let walker = db.create_character(&character(first, 1, 0, "Walker")).unwrap();
    db.create_character(&character(second, 1, 0, "Runner")).unwrap();

    assert_eq!(
        db.rename_character(walker.id, "RUNNER"),
        Err(StorageError::CharacterNameTaken { world: 1 })
    );
    let renamed = db.rename_character(walker.id, "Strider").unwrap();
    assert_eq!(renamed.name, "Strider");
    assert_eq!(
        db.get_character_by_name(1, "STRIDER").unwrap().unwrap().id,
        walker.id
    );

    // The old name is held for seven days against everyone else.
    let until = NOW + 7 * SECS_PER_DAY;
    assert_eq!(
        db.create_character(&character(second, 1, 1, "walker")),
        Err(StorageError::CharacterNameHeld { world: 1, until })
    );
    clock.set(until - 1);
    assert!(!db.name_available(1, "Walker", clock.now()).unwrap());
    clock.set(until);
    assert!(db.name_available(1, "Walker", clock.now()).unwrap());

    // The renamed character may take its own held name back before the hold ends.
    clock.set(NOW + SECS_PER_DAY);
    let back = db.rename_character(walker.id, "Strider2").unwrap();
    assert_eq!(back.name, "Strider2");
    assert_eq!(db.rename_character(walker.id, "Walker").unwrap().name, "Walker");

    type Logged = (i64, String, i64, String, String, i64, String, Option<i64>);
    let logged: Vec<Logged> = db
        .lock_conn()
        .unwrap()
        .prepare(
            "SELECT world, kind, subject_id, old_name, new_name, time, source, actor
             FROM name_changes ORDER BY id",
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
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let id = walker.id.0 as i64;
    let row = |old: &str, new: &str, time| {
        (
            1,
            "character".to_owned(),
            id,
            old.to_owned(),
            new.to_owned(),
            time,
            "administrator".to_owned(),
            None,
        )
    };
    assert_eq!(
        logged,
        [
            row("Walker", "Strider", NOW),
            row("Strider", "Strider2", NOW + SECS_PER_DAY),
            row("Strider2", "Walker", NOW + SECS_PER_DAY),
        ]
    );
}

/// CHA-004, OPS-033 (Q-1698): the purge removes a character deleted more than
/// `characters.purge_days` ago together with its items: its inventory and its own storage
/// (`storage.scope = "character"`) and storage money. A character deleted more recently stays
/// with its items, and so does the account's storage. What OPS-033 keeps stays: the purged
/// character's `item_log` rows (ISV-110 prunes those by age), its `mall_log` rows (with the
/// character cleared), its `name_changes` and the account.
#[test]
fn ops_033_purge_takes_an_expired_character_with_its_items_and_keeps_the_logs() {
    let clock = ManualClock::new(NOW);
    let db = storage(&clock);
    let owner = account(&db, "Owner");
    let old = db.create_character(&character(owner, 1, 0, "Elder")).unwrap();
    let young = db.create_character(&character(owner, 1, 1, "Younger")).unwrap();
    for (id, serial) in [(old.id, 100), (young.id, 200)] {
        let mut state = db.load_character(id).unwrap().unwrap().state;
        state.inventory = vec![slot(1, 0, serial, 5), slot(1, 1, serial + 1, 6)].into();
        db.save_character_state(id, &state).unwrap();
        let conn = db.lock_conn().unwrap();
        conn.execute(
            "INSERT INTO storage (owner_kind, world, owner, \"index\", serial, item, count, durability,
                                  state, expires, props)
             VALUES (1, 0, ?1, 0, ?2, 9, 1, 0, 0, NULL, x'5b5d')",
            params![id.0 as i64, (serial + 50) as i64],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO storage_money (owner_kind, world, owner, money, revision) VALUES (1, 0, ?1, 77, 1)",
            params![id.0 as i64],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO item_log (time, kind, serial, from_character, zone, money)
             VALUES (?1, 'gm', ?2, ?3, 1, 0)",
            params![NOW, serial as i64, id.0 as i64],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mall_log (time, account, character, kind, amount, balance, serials, \"by\", reason)
             VALUES (?1, ?2, ?3, 'grant', 5, 5, '[]', 'test', 'test')",
            params![NOW, owner.0 as i64, id.0 as i64],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO name_changes (world, kind, subject_id, old_name, new_name, time, source)
             VALUES (1, 'character', ?1, 'Before', 'After', ?2, 'administrator')",
            params![id.0 as i64, NOW],
        )
        .unwrap();
    }
    // The account's own storage, which no character purge touches.
    db.lock_conn()
        .unwrap()
        .execute(
            "INSERT INTO storage (owner_kind, world, owner, \"index\", serial, item, count, durability,
                                  state, expires, props)
             VALUES (0, 1, ?1, 0, 999, 9, 1, 0, 0, NULL, x'5b5d')",
            params![owner.0 as i64],
        )
        .unwrap();
    let count = |sql: &str, id: i64| -> i64 {
        db.lock_conn()
            .unwrap()
            .query_row(sql, [id], |row| row.get(0))
            .unwrap()
    };
    let held = |id: crate::CharId| {
        let id = id.0 as i64;
        [
            count("SELECT count(*) FROM inventory WHERE character = ?1", id),
            count(
                "SELECT count(*) FROM storage WHERE owner_kind = 1 AND owner = ?1",
                id,
            ),
            count(
                "SELECT count(*) FROM storage_money WHERE owner_kind = 1 AND owner = ?1",
                id,
            ),
        ]
    };

    db.delete_character(old.id).unwrap();
    clock.advance_days(10);
    db.delete_character(young.id).unwrap();
    clock.advance_days(21);
    // Elder was deleted 31 days ago, Younger 21: only Elder goes.
    let report = db.purge_expired(1_000).unwrap();
    assert_eq!(report.purged_characters, 1);
    assert!(db.load_character(old.id).unwrap().is_none());
    assert_eq!(held(old.id), [0, 0, 0]);
    assert!(db.load_character(young.id).unwrap().unwrap().is_deleted());
    assert_eq!(held(young.id), [2, 1, 1]);
    // Kept: the logs, the name history, the account and its storage.
    for id in [old.id, young.id] {
        let id = id.0 as i64;
        assert_eq!(
            count("SELECT count(*) FROM item_log WHERE from_character = ?1", id),
            1
        );
        assert_eq!(
            count("SELECT count(*) FROM name_changes WHERE subject_id = ?1", id),
            1
        );
    }
    assert_eq!(
        count("SELECT count(*) FROM mall_log WHERE account = ?1", owner.0 as i64),
        2
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM mall_log WHERE character IS NULL AND account = ?1",
            owner.0 as i64
        ),
        1
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM storage WHERE owner_kind = 0 AND owner = ?1",
            owner.0 as i64
        ),
        1
    );
    assert!(db.get_account_by_id(owner).unwrap().is_some());
}

/// OPS-033 (Q-1698): one purge call deletes at most `limit` expired characters and `limit`
/// expired name holds, the oldest deletions first, so a backlog of 25 goes in batches of 10, 10
/// OPS-033, CHA-009 (Q-1702): a sealed character held by an item the purge deletes goes with
/// it: Held, sealed in the expired character's inventory item, and Nested, sealed in an item of
/// Held's inventory. Kept, sealed in an item of the account's storage, which survives, stays,
/// sealed in it. The sealed characters count as purged, beyond the call's limit of one.
#[test]
fn ops_033_q_1702_purge_takes_the_sealed_characters_its_items_hold_and_keeps_the_others() {
    let clock = ManualClock::new(NOW);
    let db = storage(&clock);
    let owner = account(&db, "Owner");
    let elder = db.create_character(&character(owner, 1, 0, "Elder")).unwrap();
    let held = db.create_character(&character(owner, 1, 1, "Held")).unwrap();
    let nested = db.create_character(&character(owner, 1, 2, "Nested")).unwrap();
    let kept = db.create_character(&character(owner, 1, 3, "Kept")).unwrap();
    for (id, serial) in [(elder.id, 100), (held.id, 300)] {
        let mut state = db.load_character(id).unwrap().unwrap().state;
        state.inventory = vec![slot(1, 0, serial, 5)].into();
        db.save_character_state(id, &state).unwrap();
    }
    {
        let conn = db.lock_conn().unwrap();
        conn.execute(
            "INSERT INTO storage (owner_kind, world, owner, \"index\", serial, item, count, durability,
                                  state, expires, props)
             VALUES (0, 1, ?1, 0, 999, 9, 1, 0, 0, NULL, x'5b5d')",
            params![owner.0 as i64],
        )
        .unwrap();
        for (id, serial) in [(held.id, 100_i64), (nested.id, 300), (kept.id, 999)] {
            conn.execute(
                "UPDATE characters SET account_id = NULL, slot = NULL, sealed_in = ?2 WHERE id = ?1",
                params![id.0 as i64, serial],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sealed_items (serial, character) VALUES (?1, ?2)",
                params![serial, id.0 as i64],
            )
            .unwrap();
        }
    }
    db.delete_character(elder.id).unwrap();
    clock.advance_days(31);

    let report = db.purge_expired(1).unwrap();
    assert_eq!(report.purged_characters, 3, "Elder, Held and Nested");
    for gone in [elder.id, held.id, nested.id] {
        assert!(db.load_character(gone).unwrap().is_none(), "{gone:?}");
    }
    assert!(db.load_character(kept.id).unwrap().is_some());
    let conn = db.lock_conn().unwrap();
    let seals: Vec<(i64, i64)> = conn
        .prepare("SELECT serial, character FROM sealed_items ORDER BY serial")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(seals, [(999, kept.id.0 as i64)]);
    let sealed_in: Option<i64> = conn
        .query_row(
            "SELECT sealed_in FROM characters WHERE id = ?1",
            [kept.id.0 as i64],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(sealed_in, Some(999));
    drop(conn);
    assert_eq!(db.purge_expired(1).unwrap().purged_characters, 0);
}

/// and 5, and a fourth call finds nothing.
#[test]
fn ops_033_purge_deletes_at_most_limit_characters_and_holds_per_call() {
    let clock = ManualClock::new(NOW);
    let db = storage(&clock);
    let mut deleted = Vec::new();
    for index in 0..25_u8 {
        let owner = account(&db, &format!("Owner{index}"));
        let made = db
            .create_character(&character(owner, 1, 0, &format!("Gone{index}")))
            .unwrap();
        db.delete_character(made.id).unwrap();
        deleted.push(made.id);
        clock.advance_secs(60);
    }
    clock.advance_days(31);
    let mut reports = Vec::new();
    let mut remaining = Vec::new();
    for _ in 0..4 {
        let report = db.purge_expired(10).unwrap();
        reports.push((report.purged_characters, report.purged_name_holds));
        // Which of the 25, in deletion order, are still there.
        remaining.push(
            deleted
                .iter()
                .map(|id| db.load_character(*id).unwrap().is_some())
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(reports, [(10, 10), (10, 10), (5, 5), (0, 0)]);
    // The oldest deletions go first.
    for (batch, left) in remaining.iter().enumerate() {
        let gone = (10 * (batch + 1)).min(25);
        let expected: Vec<bool> = (0..25).map(|index| index >= gone).collect();
        assert_eq!(left, &expected, "after batch {batch}");
    }
}

/// OPS-033 (Q-1698): `social.pending_days` drops `social_pending` rows (CSS-045) older than the
/// cut-off, at most `limit` a call and the oldest first; younger rows stay for delivery.
#[test]
fn ops_033_social_pending_rows_older_than_the_cutoff_go_in_bounded_batches() {
    let clock = ManualClock::new(NOW);
    let db = storage(&clock);
    let owner = account(&db, "Owner");
    let member = db.create_character(&character(owner, 1, 0, "Member")).unwrap();
    {
        let conn = db.lock_conn().unwrap();
        for age in 0..7_i64 {
            conn.execute(
                "INSERT INTO social_pending (character, kind, clan_name, time)
                 VALUES (?1, 'clan_removed', 'Old', ?2)",
                params![member.id.0 as i64, NOW - 40 * SECS_PER_DAY - age],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO social_pending (character, kind, clan_name, time)
             VALUES (?1, 'clan_chief', 'New', ?2)",
            params![member.id.0 as i64, NOW - SECS_PER_DAY],
        )
        .unwrap();
    }
    let cutoff = NOW - 30 * SECS_PER_DAY;
    let batches: Vec<u64> = (0..4)
        .map(|_| db.prune_social_pending(cutoff, 3).unwrap())
        .collect();
    assert_eq!(batches, [3, 3, 1, 0]);
    let left: Vec<String> = db
        .lock_conn()
        .unwrap()
        .prepare("SELECT clan_name FROM social_pending")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(left, ["New"]);
}

fn create(db: &SqliteStorage, account_id: AccountId, world: WorldId, slot: u8, name: &str) -> crate::CharId {
    db.create_character(&character(account_id, world, slot, name))
        .unwrap()
        .id
}

/// SRV-002 `character list`: characters in id order, a page at a time after the last id seen,
/// of one world or all, with or without the deleted ones.
#[test]
fn srv_002_character_list_pages_in_id_order_by_world_with_or_without_the_deleted() {
    let clock = ManualClock::new(NOW);
    let db = storage(&clock);
    let first = account(&db, "First");
    let second = account(&db, "Second");
    let alda = create(&db, first, 1, 0, "Alda");
    let brin = create(&db, first, 2, 0, "Brin");
    let cato = create(&db, second, 1, 0, "Cato");
    let dara = create(&db, second, 1, 1, "Dara");
    db.delete_character(cato).unwrap();
    let ids = |world: Option<WorldId>,
               deleted: bool,
               after: Option<crate::CharId>,
               limit: u32|
     -> Vec<crate::CharId> {
        db.list_all_characters(world, deleted, after, limit)
            .unwrap()
            .iter()
            .map(|character| character.id)
            .collect()
    };
    assert_eq!(ids(None, true, None, 10), [alda, brin, cato, dara]);
    assert_eq!(ids(None, false, None, 10), [alda, brin, dara]);
    assert_eq!(ids(Some(1), true, None, 10), [alda, cato, dara]);
    assert_eq!(ids(Some(1), false, None, 10), [alda, dara]);
    assert_eq!(ids(Some(3), true, None, 10), []);
    // Pages: at most `limit` rows after the last id seen.
    assert_eq!(ids(None, true, None, 2), [alda, brin]);
    assert_eq!(ids(None, true, Some(brin), 2), [cato, dara]);
    assert_eq!(ids(None, false, Some(brin), 1), [dara]);
    assert_eq!(ids(Some(1), true, Some(alda), 1), [cato]);
    assert_eq!(ids(Some(1), false, Some(alda), 5), [dara]);
    assert_eq!(ids(None, true, Some(dara), 2), []);
    assert_eq!(ids(None, true, None, 0), []);

    let listed: Vec<_> = db
        .list_all_characters(Some(1), true, None, 10)
        .unwrap()
        .into_iter()
        .map(|character| {
            (
                character.name,
                character.world,
                character.account_id,
                character.deleted_at,
                character.state.zone,
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("Alda".to_owned(), 1, Some(first), None, 1),
            ("Cato".to_owned(), 1, Some(second), Some(NOW), 1),
            ("Dara".to_owned(), 1, Some(second), None, 1),
        ]
    );
}

/// SRV-002 `character move`: a character's zone, position and heading are written with its save
/// time; an unknown or deleted character is not found, and a position or heading that is not
/// finite is refused, leaving the character as it was.
#[test]
fn srv_002_character_move_writes_zone_position_and_heading() {
    let clock = ManualClock::new(NOW);
    let db = storage(&clock);
    let owner = account(&db, "Owner");
    let mover = create(&db, owner, 1, 0, "Mover");
    let gone = create(&db, owner, 1, 1, "Gone");
    db.delete_character(gone).unwrap();

    clock.advance_secs(30);
    db.move_character(mover, 3, [10.5, 2.0, -4.25], 1.5).unwrap();
    let moved = db.load_character(mover).unwrap().unwrap();
    assert_eq!(
        (moved.state.zone, moved.state.position, moved.state.heading),
        (3, [10.5, 2.0, -4.25], 1.5)
    );
    assert_eq!(moved.last_saved_at, NOW + 30);

    assert!(matches!(
        db.move_character(crate::CharId(999_999), 3, [0.0; 3], 0.0),
        Err(StorageError::CharacterNotFound)
    ));
    assert!(matches!(
        db.move_character(gone, 3, [0.0; 3], 0.0),
        Err(StorageError::CharacterNotFound)
    ));
    for (position, heading) in [
        ([f32::NAN, 0.0, 0.0], 0.0),
        ([0.0, f32::INFINITY, 0.0], 0.0),
        ([0.0, 0.0, 0.0], f32::NEG_INFINITY),
    ] {
        assert!(matches!(
            db.move_character(mover, 4, position, heading),
            Err(StorageError::InvalidInput(_))
        ));
    }
    assert_eq!(db.load_character(mover).unwrap().unwrap().state, moved.state);
}

/// REF-020A (Q-1726): a start's `national_points` and `gm` are seeded before the server loads:
/// the points as the saved war standing (WAR-042's `points`, which the server sends as the
/// `points.stat` stat), the GM level on the account, which login reads.
#[test]
fn ref_020a_a_start_seeds_national_points_and_the_gm_level() {
    let clock = ManualClock::new(NOW);
    let db = storage(&clock);
    let owner = account(&db, "Seeded");
    let created = db.create_character(&character(owner, 1, 0, "Seeded")).unwrap();
    let mut state = created.state.clone();
    state.standing.points = 4_321;
    db.save_character_state(created.id, &state).unwrap();
    let loaded = db.load_character(created.id).unwrap().unwrap().state;
    assert_eq!((loaded.standing.points, loaded.standing.points_month), (4_321, 0));

    db.set_gm_level(owner, crate::GmLevel::Helper).unwrap();
    assert_eq!(
        db.get_account_by_id(owner).unwrap().unwrap().gm_level,
        crate::GmLevel::Helper
    );
}

/// CHA-002 (Q-2084): creation stores the standing the new state carries, so a character created with
/// starting national points loads with them, and the default state loads with none.
#[test]
fn cha_002_q_2084_creation_stores_the_starting_national_points() {
    let clock = ManualClock::new(NOW);
    let db = storage(&clock);
    let owner = account(&db, "Pointed");
    let mut new = character(owner, 1, 0, "Pointed");
    new.state.standing.points = i64::from(u32::MAX);
    let created = db.create_character(&new).unwrap();
    let loaded = db.load_character(created.id).unwrap().unwrap().state;
    assert_eq!(loaded.standing, created.state.standing);
    assert_eq!(
        (loaded.standing.points, loaded.standing.points_month),
        (i64::from(u32::MAX), 0)
    );

    let plain = db.create_character(&character(owner, 1, 1, "Plain")).unwrap();
    let loaded = db.load_character(plain.id).unwrap().unwrap().state;
    assert_eq!(loaded.standing, crate::WarStanding::default());
}

/// CHA-005, SRV-020 (engine #96): the state save writes the class it carries, under the same
/// revision guard as the level; a state that carries no class keeps the stored one, and a stale
/// revision writes neither the level nor the class.
#[test]
fn cha_005_state_save_writes_the_class_with_the_level() {
    let clock = ManualClock::new(NOW);
    let db = storage(&clock);
    let owner = account(&db, "Changer");
    let created = db.create_character(&character(owner, 1, 0, "Changer")).unwrap();
    assert_eq!(created.class, 1);

    let mut state = created.state.clone();
    state.level = 12;
    state.class = Some(7);
    db.save_character_state(created.id, &state).unwrap();
    let loaded = db.load_character(created.id).unwrap().unwrap();
    assert_eq!((loaded.class, loaded.state.level), (7, 12));
    // Loads carry no class in the state: `Character::class` is the loaded one.
    assert_eq!(loaded.state.class, None);

    let mut unchanged = loaded.state.clone();
    unchanged.level = 13;
    db.save_character_state(created.id, &unchanged).unwrap();
    let loaded = db.load_character(created.id).unwrap().unwrap();
    assert_eq!((loaded.class, loaded.state.level), (7, 13));

    db.lock_conn()
        .unwrap()
        .execute(
            "UPDATE characters SET item_revision = item_revision + 1 WHERE id = ?1",
            [created.id.0 as i64],
        )
        .unwrap();
    let mut stale = loaded.state.clone();
    stale.level = 20;
    stale.class = Some(9);
    db.save_character_state(created.id, &stale).unwrap();
    let loaded = db.load_character(created.id).unwrap().unwrap();
    assert_eq!((loaded.class, loaded.state.level), (7, 13));
}

/// ROM-005: while a character has a room return, its saves keep everything but the location, which stays the
/// return place stored with the row; a clear writes the place it is given; a server start's sweep deletes every row
/// of its world and leaves the locations at the return places; an operator's move deletes the row.
#[test]
fn rom_005_room_returns_keep_the_saved_location() {
    let clock = ManualClock::new(NOW);
    let db = storage(&clock);
    let owner = account(&db, "Roomer");
    let created = db.create_character(&character(owner, 1, 0, "Roomer")).unwrap();
    let other = db.create_character(&character(owner, 2, 0, "Elsewhere")).unwrap();
    let mut state = created.state.clone();
    state.position = [5.0, 0.0, 5.0];
    db.save_character_state(created.id, &state).unwrap();

    let row = crate::RoomReturn {
        character: created.id,
        run: 9,
        event: 3,
        room_zone: 21,
        room: 2,
        zone: 1,
        position: [5.0, 1.0, 6.0],
        heading: 0.5,
    };
    db.store_room_return(1, &row).unwrap();
    let location = |id| {
        let state = db.load_character(id).unwrap().unwrap().state;
        (state.zone, state.position, state.heading)
    };
    assert_eq!(location(created.id), (1, [5.0, 1.0, 6.0], 0.5));

    // Play in the room: the room position is never stored, the rest of the save is.
    let mut in_room = db.load_character(created.id).unwrap().unwrap().state;
    in_room.zone = 21;
    in_room.position = [100.0, 0.0, 100.0];
    in_room.heading = 2.0;
    in_room.experience = 77;
    db.save_character_state(created.id, &in_room).unwrap();
    let saved = db.load_character(created.id).unwrap().unwrap().state;
    assert_eq!(
        (saved.zone, saved.position, saved.heading),
        (1, [5.0, 1.0, 6.0], 0.5)
    );
    assert_eq!(saved.experience, 77);

    // A start's sweep ends the run: no row, the location stays the return place, and saves move it again.
    let other_row = crate::RoomReturn {
        character: other.id,
        ..row
    };
    db.store_room_return(2, &other_row).unwrap();
    assert_eq!(db.end_room_returns(1).unwrap(), 1);
    assert_eq!(location(created.id), (1, [5.0, 1.0, 6.0], 0.5));
    db.save_character_state(created.id, &in_room).unwrap();
    assert_eq!(location(created.id), (21, [100.0, 0.0, 100.0], 2.0));
    let count = |world: WorldId| -> i64 {
        db.lock_conn()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM room_returns WHERE world = ?1",
                [world],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!((count(1), count(2)), (0, 1));

    // A clear with a place writes it; without one, the stored location stays.
    db.store_room_return(1, &row).unwrap();
    db.clear_room_return(1, created.id, Some((4, [1.0, 2.0, 3.0], 0.25)))
        .unwrap();
    assert_eq!(location(created.id), (4, [1.0, 2.0, 3.0], 0.25));
    db.clear_room_return(2, other.id, None).unwrap();
    assert_eq!(count(2), 0);

    // An operator's move wins over a room's return place.
    db.store_room_return(1, &row).unwrap();
    db.move_character(created.id, 6, [7.0, 0.0, 7.0], 1.0).unwrap();
    assert_eq!(count(1), 0);
    db.save_character_state(created.id, &in_room).unwrap();
    assert_eq!(location(created.id), (21, [100.0, 0.0, 100.0], 2.0));

    // A row for an unknown character, or a place that is not finite, is refused.
    assert!(matches!(
        db.store_room_return(
            1,
            &crate::RoomReturn {
                character: crate::CharId(999_999),
                ..row
            }
        ),
        Err(StorageError::CharacterNotFound)
    ));
    assert!(matches!(
        db.store_room_return(
            1,
            &crate::RoomReturn {
                heading: f32::NAN,
                ..row
            }
        ),
        Err(StorageError::InvalidInput(_))
    ));
}

/// ROM-031: a room reward is written with its run's row in one transaction: the payout (money, and the experience of
/// its pending state) is applied once; the same run and character again writes nothing and says so; another run pays.
#[test]
fn rom_031_a_room_reward_is_paid_once_per_run() {
    let clock = ManualClock::new(NOW);
    let db = storage(&clock);
    let owner = account(&db, "Rewarded");
    let created = db.create_character(&character(owner, 1, 0, "Rewarded")).unwrap();
    let payout = |state: &CharacterState, money: u64, experience: u64| {
        let mut pending = state.clone();
        pending.experience = experience;
        crate::WarPayout {
            character: created.id,
            previous_revision: state.item_revision,
            previous_points: state.standing.points,
            clan_change: None,
            standing: state.standing,
            title_changed: false,
            money,
            inventory: None,
            requires_absent: Vec::new(),
            pending: Some(Box::new(pending)),
        }
    };
    let commit = |run, payout| crate::RoomRewardCommit {
        world: 1,
        run,
        event: 4,
        payout,
    };
    let before = db.load_character(created.id).unwrap().unwrap().state;
    assert!(
        db.commit_room_reward(&commit(7, payout(&before, 500, 1_000)))
            .unwrap()
    );
    let paid = db.load_character(created.id).unwrap().unwrap().state;
    assert_eq!((paid.money, paid.experience), (500, 1_000));
    assert_eq!(paid.item_revision, before.item_revision + 1);

    // A retry of run 7, even planned from the state it paid, writes nothing.
    assert!(
        !db.commit_room_reward(&commit(7, payout(&paid, 900, 2_000)))
            .unwrap()
    );
    let again = db.load_character(created.id).unwrap().unwrap().state;
    assert_eq!(
        (again.money, again.experience, again.item_revision),
        (500, 1_000, paid.item_revision)
    );

    // Run 8 pays; a payout planned from a stale revision is refused and leaves no row.
    assert!(
        db.commit_room_reward(&commit(8, payout(&paid, 600, 1_500)))
            .unwrap()
    );
    assert!(
        db.commit_room_reward(&commit(9, payout(&paid, 700, 1_600)))
            .is_err()
    );
    let rows: i64 = db
        .lock_conn()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM room_rewards WHERE world = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(rows, 2);
    let last = db.load_character(created.id).unwrap().unwrap().state;
    assert_eq!((last.money, last.experience), (600, 1_500));
}
