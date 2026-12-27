#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
//! The moderation records of GM-010 to GM-012 (Q-1700) in SQLite: stored mutes, who detained a
//! character and when, closed reports, the ban history, and the item log's per-character time
//! indexes (ISV-120).

use std::sync::Arc;

use cs_storage::moderation::{Action, Detention, Request, Response, Stamp, Vote};
use cs_storage::world::{WorldRequest, WorldResponse};
use cs_storage::{
    AccountId, CharId, CharacterState, LATEST_SCHEMA_VERSION, MIGRATIONS, ManualClock, NewCharacter,
    PasswordHashConfig, SqliteStorage, Storage, StorageConfig, StorageError, password,
};
use rusqlite::Connection;

#[path = "support/storage_common.rs"]
#[allow(dead_code)]
mod common;

const WORLD: u16 = 1;

fn storage(now: i64) -> SqliteStorage {
    SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(ManualClock::new(now))).unwrap()
}

fn account(store: &SqliteStorage, name: &str) -> AccountId {
    let config = PasswordHashConfig {
        memory_kib: 1024,
        iterations: 1,
        parallelism: 1,
        salt_len: 16,
        output_len: 32,
    };
    let hash = password::hash("test password", &config).unwrap();
    store.create_account(name, &hash).unwrap().id
}

fn character(store: &SqliteStorage, account: AccountId, world: u16, name: &str) -> CharId {
    store
        .create_character(&NewCharacter {
            account_id: account,
            world,
            slot: 0,
            name: name.to_owned(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: Vec::new(),
            state: CharacterState {
                level: 1,
                hp: 10,
                ..CharacterState::default()
            },
        })
        .unwrap()
        .id
}

fn run(store: &SqliteStorage, world: u16, action: Action) -> Response {
    match store
        .world_request(&WorldRequest::Moderation(Request { world, action }))
        .unwrap()
    {
        WorldResponse::Moderation(response) => response,
        other => panic!("{other:?}"),
    }
}

fn stamp(since: i64, author: &str) -> Stamp {
    Stamp {
        since,
        author: author.to_owned(),
    }
}

fn mute(character: CharId, since: i64, until: i64, author: &str, reason: Option<&str>) -> Action {
    Action::Mute {
        character,
        stamp: stamp(since, author),
        until,
        reason: reason.map(str::to_owned),
    }
}

fn mutes(store: &SqliteStorage, world: u16, now: i64) -> Vec<(String, i64, i64, String, Option<String>)> {
    let Response::Mutes(rows) = run(store, world, Action::Mutes { now }) else {
        panic!("not a mute list")
    };
    rows.into_iter()
        .map(|row| (row.name, row.since, row.until, row.author, row.reason))
        .collect()
}

/// GM-010 (Q-1700): a mute is a stored row (so it outlives a restart and may name an offline
/// character), replaced by a new mute of the same character, listed while it runs with who
/// set it and why, and ended by an unmute. A character of another world is not found.
#[test]
fn gm_010_mutes_are_stored_replaced_listed_while_they_run_and_ended() {
    let store = storage(1_000);
    let owner = account(&store, "Owner");
    let loud = character(&store, owner, WORLD, "Loud");
    let other = account(&store, "Other");
    let quiet = character(&store, other, WORLD, "Quiet");
    let elsewhere = character(&store, other, 2, "Elsewhere");

    assert!(matches!(
        run(
            &store,
            WORLD,
            mute(loud, 1_000, 1_600, "Marshal", Some("market spam"))
        ),
        Response::Ok
    ));
    assert!(matches!(
        run(&store, WORLD, mute(quiet, 1_000, 1_060, "operator", None)),
        Response::Ok
    ));
    assert_eq!(
        mutes(&store, WORLD, 1_000),
        [
            ("Quiet".to_owned(), 1_000, 1_060, "operator".to_owned(), None),
            (
                "Loud".to_owned(),
                1_000,
                1_600,
                "Marshal".to_owned(),
                Some("market spam".to_owned())
            ),
        ]
    );
    // An ended mute is not listed.
    assert_eq!(mutes(&store, WORLD, 1_060).len(), 1);
    // A new mute replaces the old one.
    assert!(matches!(
        run(&store, WORLD, mute(loud, 1_100, 1_200, "Steward", Some("again"))),
        Response::Ok
    ));
    assert_eq!(
        mutes(&store, WORLD, 1_100),
        [(
            "Loud".to_owned(),
            1_100,
            1_200,
            "Steward".to_owned(),
            Some("again".to_owned())
        )]
    );
    // The character must be of this world.
    assert!(matches!(
        run(&store, WORLD, mute(elsewhere, 1_100, 1_200, "Marshal", None)),
        Response::NotFound
    ));
    assert!(mutes(&store, 2, 1_100).is_empty());
    assert!(matches!(run(&store, WORLD, Action::Unmute(loud)), Response::Ok));
    assert!(matches!(
        run(&store, WORLD, Action::Unmute(loud)),
        Response::NotFound
    ));
    assert!(mutes(&store, WORLD, 1_100).is_empty());
    // A reason is bounded.
    let long = "x".repeat(cs_storage::moderation::MAX_REASON_BYTES + 1);
    let refused = store
        .world_request(&WorldRequest::Moderation(Request {
            world: WORLD,
            action: mute(quiet, 1_100, 1_200, "Marshal", Some(&long)),
        }))
        .unwrap_err();
    assert!(
        matches!(refused, StorageError::InputTooLarge { .. }),
        "{refused:?}"
    );
}

/// GM-010: a detention records who detained the character and when; the list names them.
#[test]
fn gm_010_detentions_record_who_detained_and_when() {
    let store = storage(1_000);
    let owner = account(&store, "Owner");
    let rowdy = character(&store, owner, WORLD, "Rowdy");
    let record = Detention {
        character: rowdy,
        zone: 2,
        position: [1.0, 0.0, 2.0],
        heading: 0.5,
    };
    assert!(matches!(
        run(&store, WORLD, Action::Detain(record, stamp(1_234, "Marshal"))),
        Response::Ok
    ));
    let Response::Detained(rows) = run(&store, WORLD, Action::Detained) else {
        panic!("not a detention list")
    };
    let [row] = rows.as_slice() else {
        panic!("{rows:?}")
    };
    assert_eq!(
        (row.character, row.name.as_str(), row.since, row.author.as_deref()),
        (rowdy, "Rowdy", Some(1_234), Some("Marshal"))
    );
    let Response::Detentions(places) = run(&store, WORLD, Action::Detentions) else {
        panic!("not detentions")
    };
    assert_eq!(places.len(), 1);
    assert!(matches!(run(&store, WORLD, Action::Release(rowdy)), Response::Ok));
    let Response::Detained(rows) = run(&store, WORLD, Action::Detained) else {
        panic!("not a detention list")
    };
    assert!(rows.is_empty());
}

/// GM-010, GM-012 (Q-1700): a closed report leaves the open list, takes no more votes and can't
/// be closed twice; the close answers with the report it closed.
#[test]
fn gm_010_closed_reports_leave_the_open_list_and_take_no_more_votes() {
    let store = storage(1_000);
    let a = account(&store, "Plaintiff");
    let plaintiff = character(&store, a, WORLD, "Petitioner");
    let b = account(&store, "Rowdy");
    let rowdy = character(&store, b, WORLD, "Brawler");
    let c = account(&store, "Warden");
    let warden = character(&store, c, WORLD, "Marshal");
    let filed = run(
        &store,
        WORLD,
        Action::File {
            reporter: plaintiff,
            target: rowdy,
            charge: "spams the market".into(),
            now: 1_000,
            repeat_after: 0,
        },
    );
    let Response::Filed(filed) = filed else {
        panic!("{filed:?}")
    };
    let list = |store: &SqliteStorage| match run(
        store,
        WORLD,
        Action::List {
            page: 1,
            newer_than: 0,
        },
    ) {
        Response::Reports { rows, .. } => rows,
        other => panic!("{other:?}"),
    };
    let [row] = list(&store).try_into().unwrap();
    let id = row.id;
    assert_eq!(id, filed);
    let close = |report, newer_than| Action::Close {
        report,
        stamp: stamp(1_100, "Marshal"),
        reason: Some("warned".into()),
        newer_than,
    };
    // Another world's, an expired or an unknown report is not found.
    assert!(matches!(run(&store, 2, close(id, 0)), Response::NotFound));
    assert!(matches!(run(&store, WORLD, close(id, 1_001)), Response::NotFound));
    assert!(matches!(run(&store, WORLD, close(id + 1, 0)), Response::NotFound));
    let Response::Closed(closed) = run(&store, WORLD, close(id, 0)) else {
        panic!("not closed")
    };
    assert_eq!(
        (
            closed.id,
            closed.target.as_str(),
            closed.reporter.as_str(),
            closed.charge.as_str()
        ),
        (id, "Brawler", "Petitioner", "spams the market")
    );
    assert!(list(&store).is_empty());
    assert!(matches!(run(&store, WORLD, close(id, 0)), Response::NotFound));
    let vote = run(
        &store,
        WORLD,
        Action::Vote {
            report: id,
            voter: warden,
            authority: true,
            vote: Vote::Consent,
            needed: 1,
            flag_until: 2_000,
            newer_than: 0,
        },
    );
    assert!(matches!(vote, Response::NotFound), "{vote:?}");
}

/// A ban history row: the account's name, banned, time, end, author and reason.
type HistoryRow = (
    String,
    bool,
    Option<i64>,
    Option<i64>,
    Option<String>,
    Option<String>,
);

fn history(store: &SqliteStorage) -> Vec<HistoryRow> {
    let Response::BanHistory(rows) = run(store, WORLD, Action::BanHistory { limit: 100 }) else {
        panic!("not a ban history")
    };
    rows.into_iter()
        .map(|row| (row.name, row.banned, row.time, row.until, row.author, row.reason))
        .collect()
}

/// GM-012 (Q-1700): every ban and unban is kept with its time, author and reason, newest first;
/// the storage's own ban and unban (without an author) are kept too. The account's ban itself
/// is set and cleared as `ban_account` does.
#[test]
fn gm_012_bans_and_unbans_are_kept_in_the_ban_history() {
    let store = storage(5_000);
    let rowdy = account(&store, "Rowdy");
    let ban = Action::Ban {
        account: rowdy,
        stamp: stamp(4_000, "operator"),
        until: Some(9_000),
        reason: Some("market spam".into()),
    };
    assert!(matches!(run(&store, WORLD, ban), Response::Ok));
    let banned = store.get_account_by_id(rowdy).unwrap().unwrap().ban.unwrap();
    assert_eq!(
        (banned.until, banned.reason.as_deref()),
        (Some(9_000), Some("market spam"))
    );
    let unban = Action::Unban {
        account: rowdy,
        stamp: stamp(4_100, "Steward"),
    };
    assert!(matches!(run(&store, WORLD, unban), Response::Ok));
    assert!(store.get_account_by_id(rowdy).unwrap().unwrap().ban.is_none());
    store.ban_account(rowdy, None, Some("repeat offence")).unwrap();
    store.unban_account(rowdy).unwrap();
    assert_eq!(
        history(&store),
        [
            ("Rowdy".to_owned(), false, Some(5_000), None, None, None),
            (
                "Rowdy".to_owned(),
                true,
                Some(5_000),
                None,
                None,
                Some("repeat offence".to_owned())
            ),
            (
                "Rowdy".to_owned(),
                false,
                Some(4_100),
                None,
                Some("Steward".to_owned()),
                None
            ),
            (
                "Rowdy".to_owned(),
                true,
                Some(4_000),
                Some(9_000),
                Some("operator".to_owned()),
                Some("market spam".to_owned())
            ),
        ]
    );
    let missing = store
        .world_request(&WorldRequest::Moderation(Request {
            world: WORLD,
            action: Action::Unban {
                account: AccountId(999),
                stamp: stamp(1, "operator"),
            },
        }))
        .unwrap_err();
    assert!(matches!(missing, StorageError::AccountNotFound), "{missing:?}");
}

/// GM-012, ACC-006: a moderation ban's reason is held to the storage's `max_ban_reason_bytes`, as
/// `ban_account` holds it; a longer one is refused and leaves no ban and no history row.
#[test]
fn gm_012_a_ban_reason_is_held_to_the_storages_ban_reason_limit() {
    let mut config = StorageConfig::default();
    config.limits.max_ban_reason_bytes = 8;
    let store = SqliteStorage::open_in_memory(config, Arc::new(ManualClock::new(5_000))).unwrap();
    let rowdy = account(&store, "Rowdy");
    let ban = |reason: &str| Action::Ban {
        account: rowdy,
        stamp: stamp(4_000, "operator"),
        until: None,
        reason: Some(reason.to_owned()),
    };
    let refused = store
        .world_request(&WorldRequest::Moderation(Request {
            world: WORLD,
            action: ban("123456789"),
        }))
        .unwrap_err();
    assert!(
        matches!(
            refused,
            StorageError::InputTooLarge {
                field: "ban_reason",
                actual: 9,
                max: 8
            }
        ),
        "{refused:?}"
    );
    assert!(store.get_account_by_id(rowdy).unwrap().unwrap().ban.is_none());
    assert!(history(&store).is_empty());
    assert!(matches!(run(&store, WORLD, ban("12345678")), Response::Ok));
    assert_eq!(history(&store).len(), 1);
}

/// ARCH-093, GM-012: a database of the previous schema upgrades with its banned accounts in
/// the ban history (time and author unknown), its detentions and reports kept, and the item
/// log's per-character indexes replaced by per-character time indexes (ISV-120).
#[test]
fn gm_012_arch_093_an_upgrade_keeps_stored_bans_in_the_history_and_indexes_the_item_log_by_time() {
    let dir = common::test_dir();
    let path = dir.path().join("previous.sqlite");
    // Schema 20, the one before the moderation records of schema 21; later migrations apply too.
    let previous = 20;
    // Building the old schema needs no durability: per-statement syncs made it take seconds.
    let conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "synchronous", "OFF").unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);",
    )
    .unwrap();
    for migration in MIGRATIONS
        .iter()
        .filter(|migration| migration.version <= previous)
    {
        conn.execute_batch(migration.sql).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations VALUES (?1, ?2, 0)",
            rusqlite::params![migration.version, migration.name],
        )
        .unwrap();
    }
    conn.pragma_update(None, "user_version", previous).unwrap();
    conn.execute_batch(
        "INSERT INTO accounts (id, name, name_folded, password_hash, banned, ban_until, ban_reason, created_at)
         VALUES (1, 'Exile', 'exile', 'x', 1, NULL, 'cheating', 10),
                (2, 'Fine', 'fine', 'x', 0, NULL, NULL, 10);
         INSERT INTO characters (id, account_id, name, name_folded, world, nation, race, class, hp, created_at, last_saved_at)
         VALUES (12, 2, 'Held', 'held', 1, 1, 2, 3, 17, 1, 2);
         INSERT INTO detentions (character, world, zone, x, y, z, heading) VALUES (12, 1, 2, 1.0, 0.0, 1.0, 0.0);",
    )
    .unwrap();
    let store =
        SqliteStorage::open_unmigrated(&path, StorageConfig::default(), Arc::new(ManualClock::new(20)))
            .unwrap();
    let report = store.migrate().unwrap();
    assert_eq!(report.applied, (21..=LATEST_SCHEMA_VERSION).collect::<Vec<_>>());
    assert_eq!(
        history(&store),
        [(
            "Exile".to_owned(),
            true,
            None,
            None,
            None,
            Some("cheating".to_owned())
        )]
    );
    let Response::Detained(rows) = run(&store, WORLD, Action::Detained) else {
        panic!("not a detention list")
    };
    assert_eq!(
        rows.iter()
            .map(|row| (row.name.as_str(), row.since, row.author.as_deref()))
            .collect::<Vec<_>>(),
        [("Held", None, None)]
    );
    let indexes: Vec<String> = conn
        .prepare(
            "SELECT name FROM sqlite_schema WHERE type = 'index' AND tbl_name = 'item_log' ORDER BY name",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        indexes,
        [
            "item_log_expiry",
            "item_log_from_time",
            "item_log_serial",
            "item_log_time",
            "item_log_to_time"
        ]
    );
}

/// WAR-086: a report is filed only against a live character of the reporter's world and not again
/// within the repeat time; only a GM or senator (`authority`) votes, once each; the reporter alone
/// may cancel it; when the consents reach the number needed and outnumber the objections, the
/// target is flagged until the given time; the sweep drops old reports and cooldowns and ends
/// expired flags.
#[test]
fn war_086_report_votes_flag_the_target_and_the_sweep_ends_the_flag() {
    let store = storage(1_000);
    let mut people = Vec::new();
    for name in ["Accuser", "Accused", "Judge", "Senator", "Elder"] {
        let id = account(&store, &format!("{name}s"));
        people.push(character(&store, id, WORLD, name));
    }
    let far = character(&store, account(&store, "Faraway"), 2, "Faraway");
    let [accuser, accused, judge, senator, elder] = people.try_into().unwrap();
    let file = |target, now| Action::File {
        reporter: accuser,
        target,
        charge: "abuse".into(),
        now,
        repeat_after: now - 100,
    };
    assert!(matches!(run(&store, WORLD, file(far, 1_000)), Response::NotFound));
    let Response::Filed(report) = run(&store, WORLD, file(accused, 1_000)) else {
        panic!("not filed")
    };
    assert!(matches!(
        run(&store, WORLD, file(accused, 1_050)),
        Response::Already
    ));
    let vote = |voter, authority, vote| Action::Vote {
        report,
        voter,
        authority,
        vote,
        needed: 2,
        flag_until: 5_000,
        newer_than: 500,
    };
    let flags = |store: &SqliteStorage| {
        store
            .load_character(accused)
            .unwrap()
            .unwrap()
            .state
            .standing
            .standing_flags
            & 1
    };
    assert!(matches!(
        run(&store, WORLD, vote(judge, false, Vote::Consent)),
        Response::NotAllowed
    ));
    assert!(matches!(
        run(&store, WORLD, vote(judge, false, Vote::Cancel)),
        Response::NotAllowed
    ));
    assert!(matches!(
        run(&store, WORLD, vote(elder, true, Vote::Object)),
        Response::Ok
    ));
    assert!(matches!(
        run(&store, WORLD, vote(judge, true, Vote::Consent)),
        Response::Ok
    ));
    assert!(matches!(
        run(&store, WORLD, vote(judge, true, Vote::Consent)),
        Response::Already
    ));
    assert_eq!(flags(&store), 0);
    let Response::Flagged(flagged) = run(&store, WORLD, vote(senator, true, Vote::Consent)) else {
        panic!("not flagged")
    };
    assert_eq!(flagged, accused);
    assert_eq!(flags(&store), 1);
    // Too old for the vote's window.
    let mut late = vote(accuser, true, Vote::Consent);
    if let Action::Vote { newer_than, .. } = &mut late {
        *newer_than = 1_001;
    }
    assert!(matches!(run(&store, WORLD, late), Response::NotFound));

    // A second report, cancelled by its reporter: no more votes.
    let Response::Filed(second) = run(&store, WORLD, file(judge, 1_200)) else {
        panic!("not filed")
    };
    let on_second = |voter, vote| Action::Vote {
        report: second,
        voter,
        authority: true,
        vote,
        needed: 1,
        flag_until: 5_000,
        newer_than: 0,
    };
    assert!(matches!(
        run(&store, WORLD, on_second(judge, Vote::Cancel)),
        Response::NotAllowed
    ));
    assert!(matches!(
        run(&store, WORLD, on_second(accuser, Vote::Cancel)),
        Response::Ok
    ));
    assert!(matches!(
        run(&store, WORLD, on_second(senator, Vote::Consent)),
        Response::NotFound
    ));

    let sweep = |now| Action::Sweep {
        now,
        newer_than: 1_100,
        repeat_after: 1_100,
    };
    let Response::Expired(none) = run(&store, WORLD, sweep(4_999)) else {
        panic!("no sweep")
    };
    assert!(none.is_empty());
    assert_eq!(flags(&store), 1);
    let Response::Expired(ended) = run(&store, WORLD, sweep(5_000)) else {
        panic!("no sweep")
    };
    assert_eq!(ended, [accused]);
    assert_eq!(flags(&store), 0);
    // The first report is gone; its cooldown too, so it can be filed again.
    assert!(matches!(
        run(&store, WORLD, vote(elder, true, Vote::Consent)),
        Response::NotFound
    ));
    assert!(matches!(
        run(&store, WORLD, file(accused, 1_060)),
        Response::Filed(_)
    ));
}
