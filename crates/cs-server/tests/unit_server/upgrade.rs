//! A released realm's database upgrades in place and its players play on (ARCH-093, SRV-021),
//! in process on a database file in a temporary folder (TST-007).
//!
//! Each `crates/cs-storage/tests/fixtures/schema/*.sql` is a `sqlite3 .dump` of a database a
//! released server wrote (see the README there). The test rebuilds it into a file, runs
//! `cs-server migrate` on it, starts the current server on it as `cs-server run` does (which
//! migrates again at start), logs in as characters of the fixture with the passwords the
//! fixture's accounts were created with (or one an operator set), enters the world, checks the
//! inventory, clan and skill page points the release stored, walks, logs out, and checks the
//! save. `cs-storage`'s `schema_fixtures` test checks every stored value of the same files.
//!
//! Also here: a database newer than the server knows is refused by `cs-server migrate` and by
//! `cs-server run`, unchanged (ARCH-093), and so is a damaged one (OPS-031).

use std::fs;
use std::path::{Path, PathBuf};

use cs_bot::Bot;
use cs_bot::proto::{EntityId, MoveInput, MoveMode, Role, ServerMessage, SkillPointsReason};
use cs_server::admin::{self, AdminCommand, AdminContext, account};
use cs_storage::{CharId, LATEST_SCHEMA_VERSION, StorageError};

use super::upgrade_content::{COAT, LANTERN, POTION, SHIELD, SWORD, fixture_content};
use super::{Timed, WORLD, World, hello, start_unlocked, unlocked, zone_barrier};

/// What a fixture holds for one character the test plays: its account and that account's
/// generated password when the fixture kept it, the items it carries as (item, count) in place order, its clan and
/// duty, its money, and the points on its skill pages as (page, points).
struct Player {
    account: &'static str,
    /// `None` when the fixture did not keep the account's password: the test sets
    /// [`OPERATOR_PASSWORD`] on the stopped realm first, as `cs-server account password` does.
    password: Option<&'static str>,
    character: &'static str,
    items: &'static [(u32, u32)],
    clan: Option<(&'static str, u8)>,
    money: u64,
    skill_points: &'static [(u8, u16)],
}

/// The x and z of zone 1's start in the synthetic package (`cs-testdata`'s `synthetic.cszsrv`).
const ZONE_START: [f32; 2] = [7.0, 7.0];

/// The password the test gives an account whose generated password the fixture did not keep.
const OPERATOR_PASSWORD: &str = "operator-reset-7d1c2a9e";

/// The characters each fixture's test plays. A new fixture adds its entry.
const PLAYERS: &[(&str, &[Player])] = &[(
    "release-1.sql",
    &[
        Player {
            account: "Ashfall",
            password: Some("fixture-40f52fc7b678970500bc06f3"),
            character: "Ashen",
            items: &[(SWORD, 1), (SHIELD, 1), (COAT, 1), (POTION, 12), (LANTERN, 1)],
            clan: Some(("Lanterns", 1)),
            money: 2_425,
            // Release 1 dropped the points written for Ashen and Fern at their next login:
            // its content had no skill pages (SKS-021; see the fixture's README).
            skill_points: &[],
        },
        Player {
            account: "Fernhill",
            password: Some("fixture-1e41801cbb0be43acc04440b"),
            character: "Fern",
            items: &[(SWORD, 1), (SHIELD, 1), (COAT, 1), (POTION, 20)],
            clan: Some(("Lanterns", 2)),
            money: 900,
            skill_points: &[],
        },
        // The release stored these points and never ran these characters again.
        Player {
            account: "Birchway",
            password: None,
            character: "Birchwood",
            items: &[(SWORD, 1)],
            clan: None,
            money: 2_400,
            skill_points: &[(1, 3)],
        },
        Player {
            account: "Cedarly",
            password: None,
            character: "Cedarine",
            items: &[(COAT, 1)],
            clan: None,
            money: 7_700,
            skill_points: &[(3, 6)],
        },
    ],
)];

fn schema_fixtures() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../cs-storage/tests/fixtures/schema");
    let mut found: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "sql"))
        .collect();
    found.sort();
    assert!(!found.is_empty(), "no schema fixtures in {}", dir.display());
    found
}

/// A fresh state folder holding the database of `dump`, as `sqlite3 <db> < dump` rebuilds it.
fn restored(dump: &Path) -> (tempfile::TempDir, PathBuf) {
    let work = tempfile::tempdir().unwrap();
    let db = fs::canonicalize(work.path()).unwrap().join("realm.sqlite");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(&fs::read_to_string(dump).unwrap())
        .unwrap_or_else(|error| panic!("{}: {error}", dump.display()));
    drop(conn);
    (work, db)
}

/// Log in with `password`, take a ticket and enter the world as `character`.
async fn enter(
    world: &World,
    account: &str,
    password: &str,
    character: &str,
) -> (Bot, CharId, EntityId, cs_bot::ZoneEntry) {
    let mut login = world.connect().unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    login
        .login(account, password)
        .await
        .unwrap()
        .unwrap_or_else(|failure| panic!("{account}: {failure:?}"));
    let ticket = login.select_server(WORLD).await.unwrap();
    let mut bot = world.connect_world(WORLD).unwrap();
    bot.hello(hello(Role::World)).await.unwrap().unwrap();
    let list = bot.ticket(&ticket.ticket).await.unwrap();
    let id = list
        .slots
        .iter()
        .flatten()
        .find(|summary| summary.name == character)
        .unwrap_or_else(|| panic!("{character} is not listed: {list:?}"))
        .id;
    let entered = bot.select_character(id).await.unwrap();
    let entry = bot.zone_ready(entered.zone).await.unwrap();
    (bot, CharId(id), entered.entity, entry)
}

#[tokio::test]
async fn ops_srv_021_a_released_realm_upgrades_in_place_and_its_players_play_on() {
    let _timed = Timed::start("ops_srv_021_upgrade");
    for dump in schema_fixtures() {
        let name = dump.file_name().unwrap().to_string_lossy().into_owned();
        let players = PLAYERS
            .iter()
            .find(|(file, _)| *file == name)
            .unwrap_or_else(|| panic!("add the characters the test plays in {name} to PLAYERS"))
            .1;
        let (_work, db) = restored(&dump);

        // `cs-server migrate`, then `cs-server run`'s own start-up migration.
        let mut out = Vec::new();
        let report = unlocked(|| admin::migrate(&db, None, &mut out)).unwrap();
        assert_eq!(report.to_version, LATEST_SCHEMA_VERSION, "{name}");
        // `cs-server account password <account>` for the accounts whose passwords were not kept.
        {
            let release = fixture_content().build();
            let config = World::config(&release, |_| ());
            let ctx =
                unlocked(|| AdminContext::open(&db, Some(&config), AdminCommand::AccountWrite)).unwrap();
            for player in players.iter().filter(|player| player.password.is_none()) {
                let stdin = format!("{OPERATOR_PASSWORD}\n");
                account::set_password(&ctx, player.account, None, &mut stdin.as_bytes(), &mut out).unwrap();
            }
            // GM-012, ARCH-093: the release's stored bans are in the ban history, with the time
            // and author it did not record shown as unknown.
            let mut listed = Vec::new();
            let request = admin::moderation::Request::ModerationList {
                history: true,
                world: None,
            };
            admin::moderation::run(&ctx, &db, &request, None, &mut listed).unwrap();
            let listed = String::from_utf8(listed).unwrap();
            if name == "release-1.sql" {
                for wanted in [
                    "\nbans (1)\n  Exile until permanent: fixture ban\n",
                    "\nban history (1), newest first\n  unknown ban Exile until permanent by unknown: fixture ban\n",
                ] {
                    assert!(listed.contains(wanted), "{wanted:?} in\n{listed}");
                }
            }
        }
        let world = World::start_on_file(fixture_content(), |_| (), &db).await;

        for player in players {
            let password = player.password.unwrap_or(OPERATOR_PASSWORD);
            let (mut bot, id, entity, entry) =
                enter(&world, player.account, password, player.character).await;
            let inventory = entry
                .inventory
                .clone()
                .expect("the inventory arrives with the zone");
            let mut slots: Vec<_> = inventory.slots.iter().collect();
            slots.sort_by_key(|slot| (slot.pos.area, slot.pos.index));
            let items: Vec<_> = slots
                .iter()
                .map(|slot| (slot.inst.item, slot.inst.count))
                .collect();
            assert_eq!(items, player.items, "{name}: {}", player.character);
            assert_eq!(inventory.money, player.money, "{name}: {}", player.character);
            // SKS-021, SKS-091: the stored page points arrive with `SkillPoints { enter }`.
            let points = entry
                .skill_state
                .iter()
                .find_map(|message| match message {
                    ServerMessage::SkillPoints(points) if points.reason == SkillPointsReason::Enter => {
                        Some(points)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{name}: {}: no SkillPoints at entry", player.character));
            let held: Vec<_> = points
                .pages
                .iter()
                .filter(|page| page.points != 0)
                .map(|page| (page.page, page.points))
                .collect();
            assert_eq!(held, player.skill_points, "{name}: {}", player.character);

            bot.clan_members_request().unwrap();
            let members = super::until(&mut bot, |message| {
                matches!(message, ServerMessage::ClanMembers(_))
            })
            .await;
            match (player.clan, members.last()) {
                (Some((_, duty)), Some(ServerMessage::ClanMembers(list))) => {
                    let me = list
                        .members
                        .iter()
                        .find(|member| member.name == player.character)
                        .unwrap_or_else(|| panic!("{name}: {} not in {list:?}", player.character));
                    assert_eq!(me.duty, duty, "{name}: {}", player.character);
                }
                (None, _) => {}
                (_, other) => panic!("{name}: {other:?}"),
            }

            // WAR-022: zone 1 is war 9's zone and no war is open, so the character enters at the
            // zone's start whatever position the release stored, and that place is saved.
            let placed = world.saved(id).await;
            assert_eq!(
                (
                    placed.zone,
                    placed.position[0],
                    placed.position[2],
                    placed.heading
                ),
                (1, ZONE_START[0], ZONE_START[1], 0.0),
                "{name}: {}",
                player.character
            );

            // Walk a step and log out: the save stores the new position.
            let before = placed.position;
            let to = [before[0] + 0.2, before[1], before[2] + 0.1];
            bot.move_input(MoveInput {
                seq: 1,
                tick: u32::MAX,
                position: to,
                heading: 0.0,
                mode: MoveMode::Walk,
                speed: None,
            })
            .unwrap();
            zone_barrier(&mut bot, entity).await;
            world.tick_zone(WORLD, entry.entered.zone, 1).await.unwrap();
            zone_barrier(&mut bot, entity).await;
            bot.logout().await.unwrap();
            let saved = world.saved(id).await;
            assert!(
                (saved.position[0] - to[0]).abs() < 0.01 && (saved.position[2] - to[2]).abs() < 0.01,
                "{name}: {} saved at {:?}, walked to {to:?}",
                player.character,
                saved.position
            );
            // The save after the login keeps the release's page points (SKS-093).
            let stored: Vec<_> = saved.skill_points.into_iter().collect();
            assert_eq!(stored, player.skill_points, "{name}: {}", player.character);
        }
        world.end().await;
    }
}

/// ARCH-093: a database stamped with a newer schema than this server knows is refused by
/// `cs-server migrate` and by the server's start, and left as it was.
#[tokio::test]
async fn arch_093_a_newer_schema_is_refused_by_migrate_and_by_run_and_left_unchanged() {
    let _timed = Timed::start("arch_093_newer");
    let work = tempfile::tempdir().unwrap();
    let db = fs::canonicalize(work.path()).unwrap().join("realm.sqlite");
    let mut out = Vec::new();
    unlocked(|| admin::migrate(&db, None, &mut out)).unwrap();
    let future = LATEST_SCHEMA_VERSION + 1;
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, 'from_a_newer_server', 0)",
            [i64::from(future)],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", future).unwrap();
    }
    let stamp = || {
        let conn = rusqlite::Connection::open(&db).unwrap();
        let version: u32 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        let tables: i64 = conn
            .query_row("SELECT COUNT(*) FROM sqlite_schema", [], |row| row.get(0))
            .unwrap();
        (version, tables)
    };
    let before = stamp();

    let refused = unlocked(|| admin::migrate(&db, None, &mut out)).unwrap_err();
    assert!(
        matches!(
            &refused,
            admin::AdminError::Storage(StorageError::DatabaseTooNew { found, supported })
                if *found == future && *supported == LATEST_SCHEMA_VERSION
        ),
        "{refused:?}"
    );
    let release = fixture_content().build();
    let config = World::config(&release, |_| ());
    let start = start_unlocked(&config, &db).await;
    let error = start
        .expect_err("the server must refuse a newer schema")
        .to_string();
    assert!(error.contains(&future.to_string()), "{error}");
    assert_eq!(stamp(), before);
}

/// Garbage over the root page of `table`'s b-tree in the database file at `db`, as a failing
/// disk or a torn copy leaves it.
fn damage_table_root(db: &Path, table: &str) {
    use std::io::{Seek, SeekFrom, Write};
    let (page_size, root): (i64, i64) = {
        let conn = rusqlite::Connection::open(db).unwrap();
        // Everything in the main file first, so no WAL frame hides the damage.
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
        let size = conn.query_row("PRAGMA page_size", [], |row| row.get(0)).unwrap();
        let root = conn
            .query_row(
                "SELECT rootpage FROM sqlite_schema WHERE type = 'table' AND name = ?1",
                [table],
                |row| row.get(0),
            )
            .unwrap();
        (size, root)
    };
    let mut file = fs::OpenOptions::new().write(true).open(db).unwrap();
    file.seek(SeekFrom::Start(u64::try_from((root - 1) * page_size).unwrap()))
        .unwrap();
    file.write_all(&vec![0x5A; usize::try_from(page_size).unwrap()])
        .unwrap();
    file.sync_all().unwrap();
}

/// OPS-031: `cs-server migrate` and the server's start run `PRAGMA quick_check` before they
/// write to the database. A file with a damaged page is refused with the check's name, its
/// first problems and "restore from backup", exit status 4, and left byte for byte as it was; the
/// same realm before the damage starts.
#[tokio::test]
async fn ops_031_a_damaged_database_is_refused_by_migrate_and_by_run_and_left_unchanged() {
    let _timed = Timed::start("ops_031_damaged");
    let work = tempfile::tempdir().unwrap();
    let db = fs::canonicalize(work.path()).unwrap().join("realm.sqlite");
    let mut out = Vec::new();
    unlocked(|| admin::migrate(&db, None, &mut out)).unwrap();
    let release = fixture_content().build();
    let config = World::config(&release, |_| ());
    // Healthy: migrate checks it and finds nothing to do, and the server starts on it.
    out.clear();
    unlocked(|| admin::migrate(&db, None, &mut out)).unwrap();
    let healthy = start_unlocked(&config, &db)
        .await
        .expect("a healthy database starts");
    healthy.shutdown().await.unwrap();

    damage_table_root(&db, "characters");
    let before = fs::read(&db).unwrap();
    let refused = unlocked(|| admin::migrate(&db, None, &mut out)).unwrap_err();
    assert_eq!(refused.exit_code(), 4, "{refused:?}");
    let message = refused.to_string();
    for part in [db.to_str().unwrap(), "PRAGMA quick_check", "restore from backup"] {
        assert!(message.contains(part), "{part:?} missing from: {message}");
    }
    let start = start_unlocked(&config, &db).await;
    let Err(cs_server::server::HarnessError::Server(error)) = start else {
        panic!("the server must refuse a damaged database");
    };
    assert_eq!(error.exit_code(), 4, "{error:?}");
    let message = error.to_string();
    assert!(
        message.contains("PRAGMA quick_check") && message.contains("restore from backup"),
        "{message}"
    );
    assert_eq!(fs::read(&db).unwrap(), before, "the damaged file was written to");
}

/// ARCH-093 (Q-1690): the offline admin commands never migrate. Given a realm database whose
/// schema is one version older than this server's ([`older_schema`]), opening it
/// for any of them (the reads of `account list` and `character list`; the writes of `account`,
/// `clan`, `mail` and `mall`; `character rename`, `move` and `restore`, with or without the
/// configuration) fails with "run `cs-server migrate` first", which `cs-server` exits with
/// status 2, and the file's bytes stay as they were. `migrate` still upgrades it, and then the
/// commands open it.
#[tokio::test]
async fn arch_093_offline_admin_commands_refuse_an_older_schema_and_leave_it_unchanged() {
    let _timed = Timed::start("arch_093_older");
    let work = tempfile::tempdir().unwrap();
    let db = fs::canonicalize(work.path()).unwrap().join("realm.sqlite");
    let older = older_schema(&db);
    let before = fs::read(&db).unwrap();
    let release = fixture_content().build();
    let config = World::config(&release, |_| ());
    for command in [
        AdminCommand::ReadOnly,
        AdminCommand::AccountWrite,
        AdminCommand::Rename,
        AdminCommand::Move(1),
        AdminCommand::Restore,
    ] {
        for config in [None, Some(&config)] {
            let refused = unlocked(|| AdminContext::open(&db, config, command)).unwrap_err();
            assert!(
                matches!(
                    refused,
                    admin::AdminError::NeedsMigration { found, current }
                        if found == older && current == LATEST_SCHEMA_VERSION
                ),
                "{command:?}: {refused:?}"
            );
            assert_eq!(refused.to_string(), "run `cs-server migrate` first");
            assert_eq!(refused.exit_code(), 2);
            assert!(
                fs::read(&db).unwrap() == before,
                "{command:?} changed the database"
            );
        }
    }

    let mut out = Vec::new();
    let report = unlocked(|| admin::migrate(&db, None, &mut out)).unwrap();
    assert_eq!(
        (report.from_version, report.to_version),
        (older, LATEST_SCHEMA_VERSION)
    );
    unlocked(|| AdminContext::open(&db, Some(&config), AdminCommand::AccountWrite)).unwrap();
    unlocked(|| AdminContext::open(&db, None, AdminCommand::ReadOnly)).unwrap();
}

/// Writes at `db` the schema one version older than this binary's, as the previous release's
/// `migrate` left it: every migration but the last, with both version records. (Release 1's
/// fixture has the current schema, so the older one is made here.) Returns its version.
fn older_schema(db: &Path) -> u32 {
    let older = cs_storage::LATEST_SCHEMA_VERSION - 1;
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);",
    )
    .unwrap();
    for migration in cs_storage::MIGRATIONS
        .iter()
        .filter(|migration| migration.version <= older)
    {
        conn.execute_batch(migration.sql).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, 0)",
            rusqlite::params![migration.version, migration.name],
        )
        .unwrap();
    }
    conn.pragma_update(None, "user_version", older).unwrap();
    older
}
