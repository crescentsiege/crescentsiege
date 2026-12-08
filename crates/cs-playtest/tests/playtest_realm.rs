//! T-TST-06, Linux half: the playtest tool starts a realm from an assets checkout, a headless client
//! logs in and enters the world, and `--stop` from another process brings the realm down with its
//! database closed cleanly.
//!
//! The tool builds the release server, client and launcher, so these tests are ignored by default.
//! Run them by name with `--ignored`. The Crescent case needs `CS_PLAYTEST_CRESCENT` (an assets
//! checkout with its Git LFS files) and is skipped without it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use base64::Engine as _;
use cs_bot::{Bot, BotTls, proto};

/// The first build of the release binaries can take a long time on a cold target folder.
const STARTUP: Duration = Duration::from_secs(3 * 3600);

#[test]
#[ignore = "builds the release server, client and launcher; run by name with --ignored"]
fn t_tst_06_synthetic_realm_logs_in_enters_the_world_and_stops() {
    let temp = tempfile::tempdir().unwrap();
    let assets = temp.path().join("assets");
    cs_testdata::smoke::generate(&assets.join("package")).unwrap();
    playtest_round_trip(temp.path(), &assets);
}

#[test]
#[ignore = "builds the release server, client and launcher; run by name with --ignored"]
fn t_tst_06_crescent_realm_logs_in_enters_the_world_and_stops() {
    let Some(assets) = std::env::var_os("CS_PLAYTEST_CRESCENT") else {
        eprintln!("SKIPPED: set CS_PLAYTEST_CRESCENT to an assets checkout");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    playtest_round_trip(temp.path(), Path::new(&assets));
}

fn tool(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cs-playtest"));
    // PLAT-030 folders of a private user.
    command
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .stdin(Stdio::null());
    command
}

/// The tool's standard output, line by line.
fn lines(child: &mut Child) -> Receiver<String> {
    let (sender, receiver) = channel();
    let stdout = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            println!("tool: {line}");
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    receiver
}

fn playtest_round_trip(home: &Path, assets: &Path) {
    let mut playtest = tool(home)
        .args(["--crescent".as_ref(), assets.as_os_str(), "--no-client".as_ref()])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = lines(&mut playtest);
    let mut printed = Vec::new();
    let deadline = Instant::now() + STARTUP;
    while !printed.iter().any(|line: &String| line.starts_with("Stop with")) {
        let left = deadline.saturating_duration_since(Instant::now());
        match output.recv_timeout(left) {
            Ok(line) => printed.push(line),
            Err(error) => {
                let _ = playtest.kill();
                panic!("the playtest did not start ({error}): {}", printed.join("\n"));
            }
        }
    }
    let value = |prefix: &str| {
        printed
            .iter()
            .find_map(|line| line.strip_prefix(prefix))
            .unwrap_or_else(|| panic!("no {prefix:?} line"))
            .trim()
            .to_owned()
    };
    let run = PathBuf::from(value("Building release binaries. Run directory "));
    let player = value("Playtester password ");
    let gm = value("PlaytestGM (GM level 2) password ");
    // State and logs are in the PLAT-030 logs folder.
    assert!(
        run.starts_with(home.join("state/crescentsiege/logs/playtest")),
        "{}",
        run.display()
    );
    let current = fs::read_to_string(home.join("state/crescentsiege/logs/playtest/current.toml")).unwrap();
    let method = current
        .lines()
        .find_map(|line| line.strip_prefix("stop = "))
        .unwrap()
        .trim_matches('"')
        .to_owned();
    let server_help = String::from_utf8(
        Command::new(server_binary())
            .args(["run", "--help"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let expected = if server_help.contains("--stop-file") {
        "stop-file"
    } else {
        "signal"
    };
    assert_eq!(method, expected);
    eprintln!("T-TST-06: --stop uses the {method} path");

    let realm = cs_pack_core::Realm::read(run.join("client/settings/playtest/realm.csrealm"), true).unwrap();
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], realm.login().port.get()));
    let pins: Vec<String> = realm
        .tls_pins()
        .iter()
        .map(|pin| base64::engine::general_purpose::STANDARD.encode(pin))
        .collect();
    let creation = Creation::read(&assets.join("package"));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let pins: Vec<&str> = pins.iter().map(String::as_str).collect();
            tokio::time::timeout(Duration::from_secs(120), async {
                enter_world(address, &pins, "Playtester", &player, &creation).await;
                // The GM account's printed password works, and a new name creates an account
                // (ACC-005A).
                login(address, &pins, "PlaytestGM", &gm).await;
                login(address, &pins, "Newcomer7", "fresh-password-1").await;
            })
            .await
            .expect("the headless client timed out");
        });

    let stop = tool(home).arg("--stop").output().unwrap();
    let said = String::from_utf8_lossy(&stop.stdout);
    assert!(stop.status.success(), "--stop failed: {said}");
    assert!(said.contains("Playtest realm stopped."), "{said}");

    let deadline = Instant::now() + Duration::from_secs(150);
    let status = loop {
        if let Some(status) = playtest.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "the playtest did not exit after --stop"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    // The reader ends with the tool's output.
    let rest: Vec<String> = output.iter().collect();
    assert!(status.success(), "the playtest exited with {status}: {rest:?}");
    assert!(
        rest.iter().any(|line| line == "Playtest realm stopped."),
        "{rest:?}"
    );

    // The server shut down cleanly: every save confirmed and storage closed, which also ends
    // SQLite's write-ahead log.
    let log = fs::read_to_string(run.join("server.log")).unwrap();
    assert!(log.contains("cs-server stopped cleanly"), "{log}");
    assert!(run.join("realm.sqlite").is_file());
    assert!(
        !run.join("realm.sqlite-wal").exists(),
        "the database was left open"
    );
    assert!(!run.join("cs-server.ready").exists());
    assert!(
        !home
            .join("state/crescentsiege/logs/playtest/current.toml")
            .exists()
    );
    let again = tool(home).arg("--stop").output().unwrap();
    assert!(String::from_utf8_lossy(&again.stdout).contains("No running playtest realm."));
}

/// The release `cs-server` beside the tool's own target folder, as the tool builds it.
fn server_binary() -> PathBuf {
    let tool = Path::new(env!("CARGO_BIN_EXE_cs-playtest"));
    let target = tool.parent().and_then(Path::parent).unwrap();
    target
        .join("release")
        .join(format!("cs-server{}", std::env::consts::EXE_SUFFIX))
}

/// A valid character choice from the package's TOML creation tables: the first creation row of a
/// race of the first nation, and its stat points on the first creation stat.
#[derive(Debug)]
struct Creation {
    nation: u8,
    race: u16,
    class: u16,
    stats: Vec<proto::CreationStat>,
}

impl Creation {
    fn read(package: &Path) -> Self {
        let rows = |name: &str| -> Vec<toml::Table> {
            let Ok(text) = fs::read_to_string(package.join("tables").join(name)) else {
                return Vec::new();
            };
            let mut table: toml::Table = text.parse().unwrap();
            match table.remove("row") {
                Some(toml::Value::Array(rows)) => rows
                    .into_iter()
                    .filter_map(|row| row.as_table().cloned())
                    .collect(),
                _ => Vec::new(),
            }
        };
        let int = |row: &toml::Table, key: &str| row.get(key).and_then(toml::Value::as_integer);
        let nation = rows("nations.toml")
            .iter()
            .filter_map(|row| int(row, "id"))
            .min()
            .unwrap();
        let races: Vec<i64> = rows("races.toml")
            .iter()
            .filter(|row| int(row, "nation") == Some(nation))
            .filter_map(|row| int(row, "id"))
            .collect();
        let creation = rows("creation.toml")
            .into_iter()
            .find(|row| int(row, "race").is_some_and(|race| races.contains(&race)))
            .expect("a creation row for the first nation");
        let mut stats: BTreeMap<i64, i64> = rows("creation_stats.toml")
            .iter()
            .filter_map(|row| Some((int(row, "order")?, int(row, "id")?)))
            .collect();
        let points = int(&creation, "points").unwrap_or(0);
        let stats = std::mem::take(&mut stats)
            .into_values()
            .enumerate()
            .map(|(index, id)| proto::CreationStat {
                id: u16::try_from(id).unwrap(),
                points: if index == 0 {
                    u16::try_from(points).unwrap()
                } else {
                    0
                },
            })
            .collect();
        Self {
            nation: u8::try_from(nation).unwrap(),
            race: u16::try_from(int(&creation, "race").unwrap()).unwrap(),
            class: u16::try_from(int(&creation, "class").unwrap()).unwrap(),
            stats,
        }
    }
}

fn hello(role: proto::Role) -> proto::Hello {
    Bot::hello_request(
        env!("CARGO_PKG_VERSION"),
        proto::Platform::Linux,
        "playtest",
        role,
    )
}

async fn login(address: std::net::SocketAddr, pins: &[&str], account: &str, password: &str) -> Bot {
    let mut bot = Bot::connect(address, "127.0.0.1", BotTls::pinned(pins).unwrap())
        .await
        .unwrap();
    bot.hello(hello(proto::Role::Login)).await.unwrap().unwrap();
    bot.login(account, password)
        .await
        .unwrap()
        .unwrap_or_else(|fail| panic!("{account} could not log in: {fail:?}"));
    bot
}

async fn enter_world(
    address: std::net::SocketAddr,
    pins: &[&str],
    account: &str,
    password: &str,
    creation: &Creation,
) {
    let mut bot = login(address, pins, account, password).await;
    let ticket = bot.select_server(1).await.unwrap();
    assert_eq!(ticket.host, "127.0.0.1");
    let world_address = std::net::SocketAddr::from(([127, 0, 0, 1], ticket.port));
    let mut world = Bot::connect(world_address, "127.0.0.1", BotTls::pinned(pins).unwrap())
        .await
        .unwrap();
    world.hello(hello(proto::Role::World)).await.unwrap().unwrap();
    world.ticket(&ticket.ticket).await.unwrap();
    let created = world
        .create_character(proto::CreateCharacter {
            slot: 0,
            name: "Fieldhand".into(),
            nation: creation.nation,
            race: creation.race,
            class: creation.class,
            appearance: vec![0, 0],
            stats: creation.stats.clone(),
        })
        .await
        .unwrap();
    assert_eq!(created.result, proto::CreateCharacterReason::Ok, "{creation:?}");
    let entered = world.select_character(created.summary.unwrap().id).await.unwrap();
    eprintln!("entered zone {:?}", entered.zone);
    world.close(proto::DisconnectReason::Other);
}
