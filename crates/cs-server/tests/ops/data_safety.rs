//! A realm's data over months, on the real `cs-server` binary (OPS-031):
//!
//! - the start-up check: `cs-server run` and `migrate` run `PRAGMA quick_check` first, refuse a
//!   database with a damaged page with exit status 4, the problem and "restore from backup", and
//!   leave it unchanged; the backup taken before the damage starts;
//! - a restore from an older backup: after the backup the realm plays on (a new account and
//!   character, a trade, a clan), then the backup goes into a fresh server. The characters are as
//!   the backup holds them, what came later does not exist, nothing points at a missing row, a
//!   player created later gets `bad_credentials`, and a ticket the old server issued is refused;
//! - `deploy/backup-rotate.sh`, the hosting guide's scheduled backup, against a running server
//!   and with no `sqlite3` on the host: daily and weekly copies rotated over seventeen simulated
//!   days; a damaged realm whose checked backup is refused (exit status 3, no copy, nothing
//!   rotated); and a copy that fails `cs-server check-database`, left aside as `.damaged`.
//!
//! Waits are on conditions (log lines, files, messages, process exit), never on the clock.

use cs_bot::proto::{ClanCreate, SocialAction, SocialCode};

use super::*;

/// Garbage over the root page of `table`'s b-tree in the closed database at `db`, as a failing
/// disk or a torn copy leaves it.
fn damage_table_root(db: &Path, table: &str) {
    use std::io::{Seek, SeekFrom};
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

/// `cs-server run --config <file>` from the state directory, to its exit: a run that refuses
/// to start. A run that started instead is stopped, and the test fails.
async fn refused_run(realm: &Realm) -> Output {
    let mut child = cmd_with_clean_env()
        .current_dir(&realm.state)
        .arg("run")
        .arg("--config")
        .arg(&realm.config)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + WAIT;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let output = child.wait_with_output().unwrap();
            panic!(
                "cs-server run did not refuse the database:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        sleep(Duration::from_millis(25)).await;
    }
    child.wait_with_output().unwrap()
}

/// The rows of `PRAGMA foreign_key_check` and the text of `PRAGMA integrity_check`.
fn consistency(db: &Path) -> (Vec<String>, String) {
    let conn = rusqlite::Connection::open(db).unwrap();
    let dangling = conn
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |row| {
            Ok(format!(
                "{} rowid {:?} -> {}",
                row.get::<_, String>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, String>(2)?
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let integrity = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    (dangling, integrity)
}

fn count(db: &Path, sql: &str) -> i64 {
    rusqlite::Connection::open(db)
        .unwrap()
        .query_row(sql, [], |row| row.get(0))
        .unwrap()
}

/// OPS-031: `cs-server run` logs that the database passed `PRAGMA quick_check` and serves. With
/// garbage over one page, `migrate` and `run` both refuse it with exit status 4, naming the
/// check, its finding and "restore from backup", and change nothing in the file. The backup
/// taken while the database was healthy, put in its place, starts and serves the character.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ops_031_run_and_migrate_refuse_a_damaged_database_with_exit_4_and_a_backup_starts() {
    let built = drill_release();
    let release = Release::of(&built);
    let mut realm = Realm::new(&release, "", "shutdown_countdown = \"0s\"").await;
    let players = realm.seed(&drill_seats()[..1]);
    let mut server = realm.start(&[]).await;
    assert!(
        server.log_text().contains("database passed PRAGMA quick_check"),
        "{}",
        server.log_text()
    );
    let good = realm.state.join("good.sqlite");
    succeeded(&realm.cli(&["backup", good.to_str().unwrap()]));
    let player = realm.enter(&players[0]).await;
    drop(player);
    server.terminate();
    server.exits_cleanly().await;
    let healthy = saved(&realm.db, &players);

    damage_table_root(&realm.db, "characters");
    let damaged = fs::read(&realm.db).unwrap();
    let db = realm.db.to_str().unwrap().to_owned();
    for (what, output) in [
        ("migrate", realm.cli(&["migrate"])),
        ("run", refused_run(&realm).await),
    ] {
        let stderr = failed(&output);
        assert_eq!(output.status.code(), Some(4), "{what}: {stderr}");
        let last = stderr.lines().last().unwrap_or_default();
        for part in [
            "cs-server: database ",
            db.as_str(),
            "PRAGMA quick_check",
            "restore from backup",
        ] {
            assert!(last.contains(part), "{what}: {part:?} missing from {last:?}");
        }
        assert!(!stderr.contains("panicked"), "{what}: {stderr}");
        assert_eq!(fs::read(&realm.db).unwrap(), damaged, "{what} wrote to the file");
    }

    // The way back: the backup in place of the damaged file (and its WAL, if any).
    for suffix in ["", "-wal", "-shm"] {
        let mut path = realm.db.clone().into_os_string();
        path.push(suffix);
        let _ = fs::remove_file(path);
    }
    fs::copy(&good, &realm.db).unwrap();
    let mut server = realm.start(&[]).await;
    let player = realm.enter(&players[0]).await;
    entered_as_saved(&player, &healthy[0], "after the restore");
    drop(player);
    server.terminate();
    server.exits_cleanly().await;
    drop(built);
}

const NEWCOMER_ACCOUNT: &str = "Newcomer";
const NEWCOMER_PASSWORD: &str = "newcomer drill password";
const CLAN: &str = "Hearthguard";

/// OPS-031: a restore from an older backup. Two players trade a looted blade; the backup is
/// taken. Play goes on: a new account and its character, a second blade traded, a clan
/// founded, and a world ticket issued that nobody uses. The server stops with all of it saved.
/// "A week later" the backup goes into a fresh state directory and server process:
/// - the file passes `integrity_check` and `foreign_key_check` finds no row pointing at a
///   missing one;
/// - the two characters enter exactly as the backup holds them (place and every item), with
///   the first blade and not the second, and no clan;
/// - the account created later gets `bad_credentials` and its character does not exist;
/// - the old server's unused ticket is refused (`Disconnect { kicked }`): tickets live only in
///   the process that issued them, and nothing of a session is stored;
/// - the clan's name is free, and founding it again works; the realm stops cleanly and stays
///   consistent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ops_031_a_restore_from_an_older_backup_forgets_what_came_after_it() {
    let built = drill_release();
    let release = Release::of(&built);
    let mut realm = Realm::new(&release, "", "shutdown_countdown = \"0s\"").await;
    let players = realm.seed(&drill_seats()[..2]);
    let backups = realm.state.join("backups");
    fs::create_dir(&backups).unwrap();
    fs::set_permissions(&backups, fs::Permissions::from_mode(0o700)).unwrap();
    let mut server = realm.start(&[]).await;
    let mut fighter = realm.enter(&players[FIGHTER]).await;
    let mut partner = realm.enter(&players[PARTNER]).await;
    let monsters = fighter.monsters();

    // Before the backup: a blade looted and traded. A trade commits both ends at once (ISV-121).
    let (at, first) = fighter.kill_and_loot(monsters[0]).await;
    trade(&mut fighter, &mut partner, at, &first).await;
    let path = backups.join("realm-before.sqlite");
    {
        let (config, workdir, db, path, players) = (
            realm.config.clone(),
            realm.state.clone(),
            realm.db.clone(),
            path.clone(),
            players.clone(),
        );
        tokio::task::spawn_blocking(move || backup(&config, &workdir, &db, &path, &players))
            .await
            .unwrap();
    }
    let backed_up = {
        let copy = TempDir::new().unwrap();
        let file = copy.path().join("copy.sqlite");
        fs::copy(&path, &file).unwrap();
        saved(&file, &players)
    };
    assert_eq!(blades(&backed_up[PARTNER].rows), [first.serial]);
    assert!(blades(&backed_up[FIGHTER].rows).is_empty());

    // After it: a new account and character, a second trade, a clan, an unused ticket.
    let password_file = realm.state.join("newcomer-password");
    fs::write(&password_file, NEWCOMER_PASSWORD).unwrap();
    succeeded(&realm.cli(&[
        "account",
        "create",
        NEWCOMER_ACCOUNT,
        "--password-file",
        password_file.to_str().unwrap(),
    ]));
    fs::remove_file(&password_file).unwrap();
    let newcomer = create_and_enter(
        realm.forwarder.public,
        &realm.tls,
        player_source(),
        NEWCOMER_ACCOUNT,
        NEWCOMER_PASSWORD,
    )
    .await;
    let (at, second) = fighter.kill_and_loot(monsters[1]).await;
    trade(&mut fighter, &mut partner, at, &second).await;
    fighter.bot.clan_create(ClanCreate { name: CLAN.into() }).unwrap();
    let founded = receive(&mut fighter.bot, "the clan's founding", |message| match message {
        ServerMessage::SocialResult(reply) if reply.action == SocialAction::ClanCreate => Some(reply.code),
        _ => None,
    })
    .await;
    assert_eq!(founded, SocialCode::Ok);
    // The partner leaves the world, logs in again once the server has let go of it, and takes
    // a world ticket it never uses. Each try comes from a new address, so the per-address
    // connection limit (LIM-001) never counts the tries; the ticket is bound to the last one.
    drop(partner);
    let deadline = Instant::now() + WAIT;
    let (mut login_bot, ticket_source) = loop {
        let source = player_source();
        let (bot, answer) = login(
            realm.forwarder.public,
            &realm.tls,
            source,
            players[PARTNER].account,
            PASSWORD,
        )
        .await;
        match answer {
            Ok(_) => break (bot, source),
            Err(fail) if fail.reason == LoginFailReason::AlreadyOnline => {
                assert!(Instant::now() < deadline, "the partner stays online");
                sleep(Duration::from_millis(50)).await;
            }
            Err(fail) => panic!("the partner could not log in again: {fail:?}"),
        }
    };
    let stale = timeout(WAIT, login_bot.select_server(1)).await.unwrap().unwrap();
    drop((fighter, newcomer, login_bot));
    server.terminate();
    server.exits_cleanly().await;

    // The live realm holds all of it, consistently.
    let live = saved(&realm.db, &players);
    let mut both = vec![first.serial, second.serial];
    both.sort_unstable();
    assert_eq!(blades(&live[PARTNER].rows), both);
    assert_eq!(count(&realm.db, "SELECT count(*) FROM clans"), 1);
    assert_eq!(
        count(&realm.db, "SELECT count(*) FROM accounts WHERE name = 'Newcomer'"),
        1
    );
    assert_eq!(
        count(
            &realm.db,
            "SELECT count(*) FROM characters WHERE name = 'Homesteader'"
        ),
        1
    );
    assert_eq!(consistency(&realm.db), (Vec::new(), "ok".to_owned()));

    // A week later: the old backup alone in a fresh state directory, owner-only.
    let mut restored = Realm::new(&release, "", "shutdown_countdown = \"0s\"").await;
    fs::copy(&path, &restored.db).unwrap();
    fs::set_permissions(&restored.db, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(consistency(&restored.db), (Vec::new(), "ok".to_owned()));
    assert_eq!(saved(&restored.db, &players), backed_up);
    for (sql, expected) in [
        ("SELECT count(*) FROM clans", 0),
        ("SELECT count(*) FROM clan_members", 0),
        ("SELECT count(*) FROM accounts WHERE name = 'Newcomer'", 0),
        ("SELECT count(*) FROM characters WHERE name = 'Homesteader'", 0),
    ] {
        assert_eq!(count(&restored.db, sql), expected, "{sql}");
    }
    let mut server = restored.start(&[]).await;
    assert!(
        server.log_text().contains("database passed PRAGMA quick_check"),
        "{}",
        server.log_text()
    );

    // The old server's ticket, from the address it was issued to: refused.
    let mut holder = connect(
        restored.forwarder.public,
        &restored.tls,
        ticket_source,
        Role::World,
    )
    .await;
    let refused = timeout(WAIT, holder.ticket(&stale.ticket)).await.unwrap();
    assert!(
        matches!(refused, Err(BotError::Disconnected(DisconnectReason::Kicked))),
        "{refused:?}"
    );
    // The player created after the backup does not exist here.
    let (_, answer) = login(
        restored.forwarder.public,
        &restored.tls,
        player_source(),
        NEWCOMER_ACCOUNT,
        NEWCOMER_PASSWORD,
    )
    .await;
    assert_eq!(answer.unwrap_err().reason, LoginFailReason::BadCredentials);
    // The old characters, exactly as backed up.
    let mut entered = Vec::new();
    for (player, save) in players.iter().zip(&backed_up) {
        let in_world = restored.enter(player).await;
        entered_as_saved(&in_world, save, player.account);
        entered.push(in_world);
    }
    // The clan of the lost week never existed: its name is free.
    entered[FIGHTER]
        .bot
        .clan_create(ClanCreate { name: CLAN.into() })
        .unwrap();
    let founded = receive(
        &mut entered[FIGHTER].bot,
        "the clan's founding",
        |message| match message {
            ServerMessage::SocialResult(reply) if reply.action == SocialAction::ClanCreate => {
                Some(reply.code)
            }
            _ => None,
        },
    )
    .await;
    assert_eq!(founded, SocialCode::Ok);
    drop(entered);
    server.terminate();
    server.exits_cleanly().await;
    assert_eq!(consistency(&restored.db), (Vec::new(), "ok".to_owned()));
    assert_eq!(count(&restored.db, "SELECT count(*) FROM clans"), 1);
    drop(built);
}

// ---------------------------------------------------------------------------------------------
// deploy/backup-rotate.sh
// ---------------------------------------------------------------------------------------------

const ROTATE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../deploy/backup-rotate.sh");

/// The first program called `name` on `PATH`.
fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

/// A `date` that answers for the time in `now_file` (UTC seconds), so the script's runs fall on
/// the days the test chooses; and an `sh` run of the script with that `date` first on `PATH`.
/// `PATH` holds only that folder and the folders of the few programs the script runs, so a
/// `sqlite3` installed on the machine is out of its reach (OPS-031: the host needs none).
struct Rotation {
    bin: PathBuf,
    now_file: PathBuf,
    backups: PathBuf,
    config: PathBuf,
}

impl Rotation {
    fn new(state: &Path, config: &Path) -> Self {
        let bin = state.join("bin");
        fs::create_dir(&bin).unwrap();
        let now_file = state.join("now");
        let date = on_path("date").expect("date on PATH");
        // The script's other programs, each by itself in `bin`.
        for program in ["cat", "mv", "rm", "ln", "cp", "head"] {
            let path = on_path(program).unwrap_or_else(|| panic!("{program} on PATH"));
            std::os::unix::fs::symlink(path, bin.join(program)).unwrap();
        }
        let shim = bin.join("date");
        fs::write(
            &shim,
            format!(
                "#!/bin/sh\nexec {} -d \"@$(cat {})\" \"$@\"\n",
                date.display(),
                now_file.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
        let backups = state.join("backups");
        fs::create_dir(&backups).unwrap();
        fs::set_permissions(&backups, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            bin,
            now_file,
            backups,
            config: config.to_path_buf(),
        }
    }

    /// One scheduled run at `unix` seconds.
    fn run_at(&self, unix: i64, keep_daily: u32, keep_weekly: u32) -> Output {
        self.run_with(Path::new(crate::BIN), unix, keep_daily, keep_weekly)
    }

    /// One scheduled run at `unix` seconds, with `command` as `CS_BACKUP_COMMAND`.
    fn run_with(&self, command: &Path, unix: i64, keep_daily: u32, keep_weekly: u32) -> Output {
        fs::write(&self.now_file, unix.to_string()).unwrap();
        assert!(!self.bin.join("sqlite3").exists());
        Command::new(on_path("sh").expect("sh on PATH"))
            .arg(ROTATE)
            .arg(&self.backups)
            .env_clear()
            .env("PATH", &self.bin)
            .env("CS_BACKUP_COMMAND", command)
            .env("CS_BACKUP_CONFIG", &self.config)
            .env("KEEP_DAILY", keep_daily.to_string())
            .env("KEEP_WEEKLY", keep_weekly.to_string())
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    /// The backup directory's file names, sorted.
    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.backups)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

/// OPS-031 (Q-1698): `deploy/backup-rotate.sh` against a running server, with no `sqlite3` the
/// script could run, once a day for seventeen days from Monday 2 November 2026, keeping 3 daily
/// and 2 weekly copies. Each run backs up through `cs-server backup`, which checks its copy, and
/// checks the published copy with `cs-server check-database`; the first copy of each ISO week is
/// kept as `weekly-<year>-W<week>.sqlite`; at the end the three newest daily and the two newest
/// weekly copies are left, each a sound database with the realm's characters. Then, with the
/// server stopped and a page of its database damaged, `cs-server backup` refuses with status 4
/// and deletes its copy: the run exits 3, writes nothing (no copy, no temporary file) and
/// rotates nothing. A copy that is damaged once published fails `check-database`: the run
/// exits 3, leaves it aside as `.damaged` with the problems on standard error, and rotates
/// nothing. A run whose `cs-server backup` fails otherwise exits 2 and writes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ops_031_backup_rotate_keeps_daily_and_weekly_copies_and_sets_a_damaged_one_aside() {
    let built = drill_release();
    let release = Release::of(&built);
    let mut realm = Realm::new(&release, "", "shutdown_countdown = \"0s\"").await;
    let players = realm.seed(&drill_seats()[..1]);
    let rotation = Rotation::new(&realm.state, &realm.config);
    let mut server = realm.start(&[]).await;

    const MONDAY: i64 = 1_793_588_400; // 2026-11-02T03:00:00Z
    for day in 0..17 {
        let output = rotation.run_at(MONDAY + day * cs_storage::SECS_PER_DAY, 3, 2);
        let stdout = succeeded(&output);
        assert!(stdout.contains("backed up and checked "), "{stdout}");
        // Monday 2, 9 and 16 November start ISO weeks 45, 46 and 47.
        assert_eq!(stdout.contains("kept "), day % 7 == 0, "day {day}: {stdout}");
    }
    assert_eq!(
        rotation.files(),
        [
            "realm-20261116T030000Z.sqlite",
            "realm-20261117T030000Z.sqlite",
            "realm-20261118T030000Z.sqlite",
            "weekly-2026-W46.sqlite",
            "weekly-2026-W47.sqlite",
        ]
    );
    let character = saved(&realm.db, &players);
    for name in rotation.files() {
        let copy = TempDir::new().unwrap();
        let file = copy.path().join("copy.sqlite");
        fs::copy(rotation.backups.join(&name), &file).unwrap();
        assert_eq!(consistency(&file), (Vec::new(), "ok".to_owned()), "{name}");
        assert_eq!(saved(&file, &players), character, "{name}");
    }
    server.terminate();
    server.exits_cleanly().await;

    // A damaged realm: the backup's own check refuses the copy and deletes it. Exit 3, nothing
    // written, nothing rotated.
    damage_table_root(&realm.db, "characters");
    let before = rotation.files();
    let output = rotation.run_at(MONDAY + 17 * cs_storage::SECS_PER_DAY, 1, 1);
    let stderr = failed(&output);
    assert_eq!(output.status.code(), Some(3), "{stderr}");
    assert!(
        stderr.contains("failed PRAGMA integrity_check") && stderr.contains("was deleted"),
        "{stderr}"
    );
    assert_eq!(rotation.files(), before);

    // A copy damaged after it was published (a `CS_BACKUP_COMMAND` whose `backup` puts a damaged
    // file in place, and runs the real `check-database`): set aside, exit 3, nothing rotated.
    let damaged = realm.state.join("damaged.sqlite");
    fs::copy(&realm.db, &damaged).unwrap();
    let command = rotation.bin.join("cs-server-shim");
    fs::write(
        &command,
        format!(
            "#!/bin/sh\nif [ \"$1\" = backup ]; then exec cp {} \"$4\"; fi\nexec {} \"$@\"\n",
            damaged.display(),
            crate::BIN
        ),
    )
    .unwrap();
    fs::set_permissions(&command, fs::Permissions::from_mode(0o755)).unwrap();
    let output = rotation.run_with(&command, MONDAY + 17 * cs_storage::SECS_PER_DAY + 60, 1, 1);
    let stderr = failed(&output);
    assert_eq!(output.status.code(), Some(3), "{stderr}");
    assert!(
        stderr.contains("failed PRAGMA integrity_check") && stderr.contains(".damaged"),
        "{stderr}"
    );
    let mut expected = before.clone();
    expected.push("realm-20261119T030100Z.sqlite.damaged".to_owned());
    expected.sort();
    assert_eq!(rotation.files(), expected);

    // A backup that fails writes nothing: exit 2.
    fs::write(&realm.config, "this is not a configuration").unwrap();
    let output = rotation.run_at(MONDAY + 18 * cs_storage::SECS_PER_DAY, 1, 1);
    let stderr = failed(&output);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("cs-server backup failed"), "{stderr}");
    assert_eq!(rotation.files(), expected);
    drop(built);
}
