#![allow(clippy::expect_used, clippy::panic)]
//! Storage tests that do heavy work on purpose: a password hash at the full-cost Argon2id defaults
//! (64 MiB, 3 passes), and a world filled to its million-clan limit. Each takes about a second or
//! more on a busy host, over the TST-007 unit-test budget, so this target is not a unit target;
//! the in-process storage tests are in `storage_tests`.

use cs_storage::{CharId, PasswordHashConfig, SqliteStorage, Storage, password};

#[path = "support/storage_common.rs"]
#[allow(dead_code)]
mod common;
use common::{fast_hash, sample_character, test_dir};

/// A direct SQLite connection for setting up a test database, without fsync.
fn raw_open(path: impl AsRef<std::path::Path>) -> rusqlite::Result<rusqlite::Connection> {
    let conn = rusqlite::Connection::open(path)?;
    conn.pragma_update(None, "synchronous", "OFF")?;
    Ok(conn)
}

/// T-ACC-01 (ACC-002): a hash at the default Argon2id parameters carries them in its PHC string,
/// verifies the right password only, and needs no rehash at those defaults. (Split out of
/// `storage_tests::t_acc_01_rules_hashing_and_parameter_upgrade`, which checks the defaults' values.)
#[test]
fn acc_002_default_argon2id_hash_verifies_and_needs_no_rehash() {
    let default_cfg = PasswordHashConfig::default();
    let phc = password::hash("correct horse battery staple", &default_cfg).expect("default Argon2id hash");
    assert!(phc.as_phc().starts_with("$argon2id$v=19$m=65536,t=3,p=1$"));
    assert_eq!(format!("{phc:?}"), "EncodedPasswordHash([REDACTED])");
    let inspected = phc.params().expect("inspect PHC");
    assert_eq!(inspected.algorithm, "argon2id");
    assert_eq!(inspected.version, Some(19));
    assert_eq!(inspected.memory_kib, 65_536);
    assert_eq!(inspected.iterations, 3);
    assert_eq!(inspected.parallelism, 1);
    assert_eq!(inspected.salt_len, 16);
    assert_eq!(inspected.output_len, 32);
    assert!(password::verify("correct horse battery staple", &phc).expect("verify"));
    assert!(!password::verify("wrong password", &phc).expect("verify"));
    assert!(!password::needs_rehash(&phc, &default_cfg).expect("needs_rehash"));
}

/// T-CSS-01 (CSS-013, CSS-045): a world holds at most 1,000,000 active clans, refused as `Limit`
/// (disbanded clans and other worlds do not count), and a character keeps at most 32 pending
/// entries, the oldest evicted.
#[test]
fn css_013_clan_count_and_pending_entry_limits() {
    use cs_storage::clans::{Change, Clan, Member, Pending, PendingKind, Request, Response};
    use cs_storage::world::{WorldRequest, WorldResponse};

    let dir = test_dir();
    let path = dir.path().join("clan-limits.sqlite");
    let db = SqliteStorage::open_default(&path).unwrap();
    let account = db.create_account("Limits", &fast_hash("password123")).unwrap().id;
    let ids: Vec<CharId> = ["First", "Second", "Third"]
        .iter()
        .enumerate()
        .map(|(slot, name)| {
            db.create_character(&sample_character(account, 1, slot as u8, name))
                .unwrap()
                .id
        })
        .collect();
    let conn = raw_open(&path).unwrap();
    conn.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 999999)
         INSERT INTO clans (world, nation, name, name_folded, chief, tier, grade, created)
         SELECT 1, 1, 'c' || i, 'c' || i, 0, 1, 1, 1 FROM n;
         INSERT INTO clans (world, nation, name, name_folded, chief, tier, grade, created)
         VALUES (2, 1, 'other', 'other', 0, 1, 1, 1);",
    )
    .unwrap();
    let create = |chief: CharId, name: &str| {
        let WorldResponse::Clan(response) = db
            .world_request(&WorldRequest::Clan(Box::new(Request::Create {
                world: 1,
                clan: Clan::new(1, name.into(), chief, 1, 5, 1),
                chief: Member {
                    character: chief,
                    clan: 0,
                    name: String::new(),
                    level: 1,
                    class: 3,
                    duty: 1,
                    joined: 1,
                    donated: 0,
                    last_online: 1,
                    note: String::new(),
                },
                payment: None,
            })))
            .unwrap()
        else {
            unreachable!("not a clan response")
        };
        response
    };
    let Response::Created(last) = create(ids[0], "Last") else {
        panic!("the one-millionth clan is refused")
    };
    assert!(matches!(create(ids[1], "Over"), Response::Limit));
    conn.execute("UPDATE clans SET disbanded = 1 WHERE name = 'c1'", [])
        .unwrap();
    assert!(matches!(create(ids[1], "Over"), Response::Created(_)));
    assert!(matches!(create(ids[2], "Again"), Response::Limit));

    let clan: Clan = {
        let mut clan = Clan::new(1, "Last".into(), ids[0], 1, 5, 1);
        clan.id = last;
        clan
    };
    let entry = |character, time| Pending {
        id: 0,
        character,
        kind: PendingKind::Removed,
        clan_name: format!("t{time}"),
        time,
    };
    let mut pending: Vec<_> = (1..=34).map(|time| entry(ids[1], time)).collect();
    pending.push(entry(ids[2], 1));
    let WorldResponse::Clan(response) = db
        .world_request(&WorldRequest::Clan(Box::new(Request::Change {
            actor: None,
            change: Change {
                clan,
                upsert: Vec::new(),
                remove: Vec::new(),
                pending,
                disband: None,
                conflict_end: None,
                alliances: Vec::new(),
            },
        })))
        .unwrap()
    else {
        unreachable!("not a clan response")
    };
    assert!(matches!(response, Response::Changed(_)));
    let stored = |character: CharId| {
        let WorldResponse::Clan(response) = db
            .world_request(&WorldRequest::Clan(Box::new(Request::Pending(character))))
            .unwrap()
        else {
            unreachable!("not a clan response")
        };
        let Response::Pending(entries) = response else {
            panic!("pending entries not read")
        };
        entries.iter().map(|entry| entry.time).collect::<Vec<_>>()
    };
    assert_eq!(stored(ids[1]), (3..=34).collect::<Vec<_>>());
    assert_eq!(stored(ids[2]), [1]);
}
