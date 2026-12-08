//! Character names, deletion, restore and purge (specs/42 CHA-003, CHA-004) on an in-memory
//! database and a manual clock (TST-007).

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
    db.purge_expired().unwrap();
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
