//! T-SRV-03 (SRV-003, SRV-011), SRV-030 and SRV-031 against a real `cs-server run` process:
//! graceful shutdown with ten headless clients, the second-signal skip, `cs-server status`,
//! and the live admin commands sent through the status socket.

#![allow(clippy::panic)]

use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use cs_bot::{
    Bot, BotError, BotTls,
    proto::{
        CreateCharacter, CreateCharacterReason, DisconnectReason, EnterWorld, Hello, HelloRejectReason, Role,
        ServerMessage,
    },
};
use cs_server::ops::StatusReport;
use cs_server::ops::shutdown::SHUTDOWN_NOTICE;
use rcgen::PublicKeyData;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use cs_server::server::{Server, ServerError};
use cs_storage::CharId;

use super::login_network::{PASSWORD, begin, connect, fixture, hello, seed};
use super::{
    BuiltRelease, Duration, Instant, ReleaseOverrides, STANDARD, SecretKey, ServerConfig, SqliteStorage,
    Storage, TempDir, UNKNOWN_SHOP_ITEM, build_synthetic_release, cmd_with_clean_env, password,
    seed_character, shop_item_number_release, write_server_config,
};
use base64::Engine as _;

use super::WAIT;

/// A `cs-server run` child process with its configuration, log file and client identity.
struct Running {
    child: Child,
    config: PathBuf,
    db: PathBuf,
    log: PathBuf,
    addr: SocketAddr,
    tls: BotTls,
}

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub(super) fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

impl Running {
    /// Seeds `accounts` (and whatever `seed` adds), starts the server, and waits for its
    /// ready file. `server_toml` holds `[server]` keys.
    fn start(
        work: &Path,
        release: &BuiltRelease,
        server_toml: &str,
        accounts: &[&str],
        seed: impl FnOnce(&SqliteStorage),
    ) -> Self {
        let db = work.join("ops.sqlite");
        let extra = format!(
            "\n[limits]\nmax_connections_per_ip = 100\nnew_connections_per_ip_per_minute = 1000\n\n[server]\n{server_toml}"
        );
        let (config_path, _) = write_server_config(work, release, &db, &extra);
        let config = ServerConfig::load(Some(&config_path), &[]).unwrap();
        {
            let sqlite = SqliteStorage::open_default(&config.storage.path).unwrap();
            let hash = password::hash(PASSWORD, &config.login.password_hash).unwrap();
            for name in accounts {
                sqlite.create_account(name, &hash).unwrap();
            }
            seed(&sqlite);
        }
        let key = rcgen::KeyPair::from_pem(&fs::read_to_string(&config.tls.key_file).unwrap()).unwrap();
        let spki = key.subject_public_key_info();
        let pin = STANDARD.encode(ring::digest::digest(&ring::digest::SHA256, &spki).as_ref());
        let tls = BotTls::pinned(&[&pin]).unwrap();

        // Login and world share one listener on a fixed port, so the test knows where to connect. `free_port()`
        // releases the port before the server binds it, so a parallel test can take it first: retry only that case.
        let ready = work.join("server.ready");
        let log = work.join("server.log");
        let mut attempts = 0;
        loop {
            attempts += 1;
            let port = free_port();
            let _ = fs::remove_file(&ready);
            let child = cmd_with_clean_env()
                .args(["run", "--config"])
                .arg(&config_path)
                .args(["--set", &format!("login.port={port}")])
                .args(["--set", &format!("world.port={port}")])
                .arg("--ready-file")
                .arg(&ready)
                .stdout(Stdio::null())
                .stderr(File::create(&log).unwrap())
                .spawn()
                .unwrap();
            let mut running = Self {
                child,
                config: config_path.clone(),
                db: db.clone(),
                log: log.clone(),
                addr: SocketAddr::from(([127, 0, 0, 1], port)),
                tls: tls.clone(),
            };
            let deadline = Instant::now() + WAIT;
            let mut lost_port = false;
            while !ready.exists() {
                if let Some(status) = running.child.try_wait().unwrap() {
                    let text = running.log_text();
                    if attempts < 5 && text.to_ascii_lowercase().contains("address already in use") {
                        lost_port = true;
                        break;
                    }
                    panic!("cs-server exited early with {status}:\n{text}");
                }
                assert!(
                    Instant::now() < deadline,
                    "server not ready:\n{}",
                    running.log_text()
                );
                std::thread::sleep(Duration::from_millis(25));
            }
            if !lost_port {
                break running;
            }
        }
    }

    fn log_text(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn socket(&self) -> PathBuf {
        self.config.with_file_name("run").join("cs-server.sock")
    }

    /// Runs `cs-server <args> --config <file>`, with `stdin` if given.
    fn cli(&self, args: &[&str]) -> Output {
        cmd_with_clean_env()
            .args(args)
            .arg("--config")
            .arg(&self.config)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn signal(&self) {
        let status = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success(), "kill -TERM failed");
    }

    async fn exit_status(&mut self, limit: Duration) -> std::process::ExitStatus {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "server did not exit:\n{}",
                self.log_text()
            );
            sleep(Duration::from_millis(25)).await;
        }
    }
}

fn text(output: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[track_caller]
pub(super) fn succeeded(output: &Output) -> String {
    let (stdout, stderr) = text(output);
    assert!(output.status.success(), "stdout:\n{stdout}\nstderr:\n{stderr}");
    stdout
}

#[track_caller]
pub(super) fn failed(output: &Output) -> String {
    let (stdout, stderr) = text(output);
    assert!(!output.status.success(), "stdout:\n{stdout}\nstderr:\n{stderr}");
    stderr
}

fn market_reload_release(
    key: &SecretKey,
    enabled: bool,
    maximum: u64,
    invalid: bool,
    release: u64,
) -> BuiltRelease {
    let switches = format!("[stall]\nenabled = {enabled}\n[mall]\nenabled = {enabled}");
    let limits = format!("[mall]\nbalance_max = {maximum}");
    let mut overrides = ReleaseOverrides {
        release_number: std::num::NonZeroU64::new(release),
        signing_key: Some(key),
        extra_files: std::collections::BTreeMap::from([
            (
                "profile/profile.toml",
                "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'stalls', 'stalls_world']",
            ),
            ("profile/stalls.toml", switches.as_str()),
            ("profile/world/stalls.toml", limits.as_str()),
        ]),
        asset_roles: std::collections::BTreeMap::from([(
            "profile/world/stalls.toml",
            cs_pack_core::Role::Server,
        )]),
        ..Default::default()
    };
    if invalid {
        overrides.replace_assets.insert(
            "profile/stalls.toml",
            b"[stall]\nenabled = false\nplaces = 0\n[mall]\nenabled = false".to_vec(),
        );
    }
    build_synthetic_release(overrides)
}

async fn open_market_windows(running: &Running) -> (Bot, EnterWorld, Bot, EnterWorld) {
    use super::network_support::receive_matching;
    use cs_bot::proto::{ItemCode, MallRequest, StallOpen};

    let (mut seller, _, seller_entry) = enter_world(running, "MarketSeller", "Seller").await;
    let (mut buyer, _, buyer_entry) = enter_world(running, "MarketBuyer", "Buyer").await;
    seller.stall_open(StallOpen { seq: 1 }).unwrap();
    receive_matching(&mut seller, "stall open result", |message| {
        matches!(message, ServerMessage::ItemResult(result) if result.seq == 1 && result.code == ItemCode::Ok)
    }).await;
    buyer.mall_request(MallRequest { seq: 1 }).unwrap();
    receive_matching(&mut buyer, "mall open", |message| {
        matches!(message, ServerMessage::MallOpen(_))
    })
    .await;
    (seller, seller_entry, buyer, buyer_entry)
}

async fn expect_market_windows_closed(seller: &mut Bot, buyer: &mut Bot) {
    use super::network_support::receive_matching;
    use cs_bot::proto::{ItemCode, StallState};

    receive_matching(
        seller,
        "stall closed after reload",
        |message| matches!(message, ServerMessage::StallPlaces(places) if places.state == StallState::None),
    )
    .await;
    receive_matching(buyer, "mall closed after reload", |message| {
        matches!(message, ServerMessage::MallClosed(closed) if closed.code == ItemCode::Unavailable)
    }).await;
}

#[tokio::test]
async fn t_srv_032_t_mcs_07_sighup_reloads_stall_and_mall_availability() {
    let key = SecretKey::generate().unwrap();
    let release = market_reload_release(&key, true, 100, false, 1);
    let disabled = market_reload_release(&key, false, 100, false, 1);
    let work = TempDir::new().unwrap();
    let mut running = Running::start(
        work.path(),
        &release,
        "shutdown_countdown = \"0s\"\n",
        &["MarketSeller", "MarketBuyer"],
        |_| {},
    );
    let (mut seller, _, mut buyer, _) = open_market_windows(&running).await;

    release.replace_content(&disabled);
    assert!(
        Command::new("kill")
            .args(["-HUP", &running.child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    expect_market_windows_closed(&mut seller, &mut buyer).await;

    running.signal();
    assert!(running.exit_status(WAIT).await.success());
    let log = running.log_text();
    assert!(
        log.lines()
            .any(|line| line.contains("profile market availability reloaded")
                && line.contains("stall_enabled=false")
                && line.contains("mall_enabled=false")),
        "{log}"
    );
}

#[tokio::test]
async fn t_srv_032_cli_validates_and_applies_only_reloadable_keys() {
    use super::network_support::{receive_matching, zone_barrier};
    use cs_bot::proto::{ItemCode, StallOpen, StallState};

    const CANDIDATE_MAXIMUM: u64 = 731_246_905_321;
    let key = SecretKey::generate().unwrap();
    let release = market_reload_release(&key, true, 100, false, 1);
    let invalid = market_reload_release(&key, false, CANDIDATE_MAXIMUM, true, 1);
    let newer = market_reload_release(&key, false, CANDIDATE_MAXIMUM, false, 2);
    let disabled = market_reload_release(&key, false, CANDIDATE_MAXIMUM, false, 1);
    let work = TempDir::new().unwrap();
    let mut running = Running::start(
        work.path(),
        &release,
        "shutdown_countdown = \"0s\"\n",
        &["MarketSeller", "MarketBuyer"],
        |_| {},
    );
    let (mut seller, seller_entry, mut buyer, buyer_entry) = open_market_windows(&running).await;

    for (seq, candidate, expected) in [(2, &invalid, "stall.places"), (3, &newer, "release 2")] {
        release.replace_content(candidate);
        let error = failed(&running.cli(&["reload"]));
        assert!(error.contains(expected), "{error}");
        if seq == 3 {
            assert!(error.contains("requires a restart"), "{error}");
        }
        zone_barrier(&mut seller, seller_entry.entity, |message| {
            matches!(message, ServerMessage::StallPlaces(places) if places.state == StallState::None)
        }).await;
        zone_barrier(&mut buyer, buyer_entry.entity, |message| {
            matches!(message, ServerMessage::MallClosed(_))
        })
        .await;
        seller.stall_open(StallOpen { seq }).unwrap();
        receive_matching(&mut seller, "existing stall after refused reload", |message| {
            matches!(message, ServerMessage::ItemResult(result)
                if result.seq == seq && result.code == ItemCode::WrongState)
        })
        .await;
        assert!(succeeded(&running.cli(&["status"])).contains("uptime"));
    }

    release.replace_content(&disabled);
    let output = succeeded(&running.cli(&["reload"]));
    assert_eq!(
        output,
        "Applied: stall.enabled, mall.enabled\nRestart required: mall.balance_max\n"
    );
    expect_market_windows_closed(&mut seller, &mut buyer).await;

    // The startup ceiling still applies to live grants after both switches changed.
    let grant = succeeded(&running.cli(&["mall", "grant", "MarketBuyer", "150"]));
    assert!(grant.contains("100 mall points"), "{grant}");

    running.signal();
    assert!(running.exit_status(WAIT).await.success());
    let log = running.log_text();
    assert!(
        log.contains("profile reload failed") && log.contains("stall.places"),
        "{log}"
    );
    assert!(
        log.lines()
            .any(|line| line.contains("profile market availability reloaded")
                && line.contains("restart_required")
                && line.contains("mall.balance_max")),
        "{log}"
    );
    assert!(!log.contains(&CANDIDATE_MAXIMUM.to_string()), "{log}");
}

#[tokio::test]
async fn t_srv_032_cli_refuses_unknown_shop_item_on_reload() {
    let key = SecretKey::generate().unwrap();
    let release = shop_item_number_release(&key, 21);
    let invalid = shop_item_number_release(&key, 22);
    let work = TempDir::new().unwrap();
    let mut running = Running::start(
        work.path(),
        &release,
        "shutdown_countdown = \"0s\"\n",
        &[],
        |_| {},
    );

    release.replace_content(&invalid);
    let error = failed(&running.cli(&["reload"]));
    assert_eq!(error.matches(UNKNOWN_SHOP_ITEM).count(), 1, "{error}");
    assert!(succeeded(&running.cli(&["status"])).contains("uptime"));

    running.signal();
    assert!(running.exit_status(WAIT).await.success());
    let log = running.log_text();
    assert!(
        log.contains("profile reload failed") && log.contains(UNKNOWN_SHOP_ITEM),
        "{log}"
    );
}

#[tokio::test]
async fn ops_031_online_backup_is_a_valid_snapshot_during_wal_writes() {
    let work = TempDir::new().unwrap();
    let release = build_synthetic_release(ReleaseOverrides::default());
    let mut running = Running::start(
        work.path(),
        &release,
        "shutdown_countdown = \"0s\"\n",
        &[],
        |db| {
            db.kv_set("backup-test", "committed").unwrap();
        },
    );
    let mut writer = rusqlite::Connection::open(&running.db).unwrap();
    let write = writer
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    write
        .execute(
            "UPDATE kv SET value = 'in progress' WHERE key = 'backup-test'",
            [],
        )
        .unwrap();

    let path = work.path().join("backup.sqlite");
    let args = ["backup", path.to_str().unwrap()];
    assert!(succeeded(&running.cli(&args)).contains("backed up"));
    assert!(running.child.try_wait().unwrap().is_none());
    write.commit().unwrap();

    // Restore just the published file to a different directory and open it as an ordinary DB.
    let restore = TempDir::new().unwrap();
    let restored = restore.path().join("realm.sqlite");
    fs::copy(&path, &restored).unwrap();
    let snapshot = rusqlite::Connection::open(restored).unwrap();
    let integrity: String = snapshot
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    let read_value = |db: &rusqlite::Connection| -> String {
        db.query_row("SELECT value FROM kv WHERE key = 'backup-test'", [], |row| {
            row.get(0)
        })
        .unwrap()
    };
    assert_eq!(read_value(&snapshot), "committed");
    assert_eq!(read_value(&writer), "in progress");

    let existing = fs::read(&path).unwrap();
    assert!(failed(&running.cli(&args)).contains("backup"));
    assert_eq!(fs::read(path).unwrap(), existing);
    assert!(failed(&running.cli(&["backup", running.db.to_str().unwrap()])).contains("backup"));
    assert_eq!(read_value(&writer), "in progress");
    running.signal();
    assert!(running.exit_status(WAIT).await.success());
}

/// Logs `account` in, takes a world ticket, creates `hero` and enters the world with it.
async fn enter_world(server: &Running, account: &str, hero: &str) -> (Bot, u64, EnterWorld) {
    enter_world_at(server.addr, &server.tls, account, hero).await
}

/// [`enter_world`] against the login listener at `login`; the world is where the ticket says.
async fn enter_world_at(
    login: SocketAddr,
    tls: &BotTls,
    account: &str,
    hero: &str,
) -> (Bot, u64, EnterWorld) {
    let mut bot = ticketed_world(login, tls, account).await;
    let created = bot
        .create_character(CreateCharacter {
            slot: 0,
            name: hero.to_owned(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: vec![0, 0],
            stats: Vec::new(),
        })
        .await
        .unwrap();
    assert_eq!(created.result, CreateCharacterReason::Ok, "{hero}");
    let id = created.summary.unwrap().id;
    let enter = bot.select_character(id).await.unwrap();
    bot.zone_ready(enter.zone).await.unwrap();
    (bot, id, enter)
}

async fn ticketed_world(login: SocketAddr, tls: &BotTls, account: &str) -> Bot {
    let mut client = begin(login, tls.clone()).await;
    client.login(account, PASSWORD).await.unwrap().unwrap();
    let ticket = client.select_server(1).await.unwrap();
    let world = SocketAddr::new(login.ip(), ticket.port);
    let mut bot = connect(world, tls.clone()).await;
    bot.hello(Hello {
        role: Role::World,
        ..hello()
    })
    .await
    .unwrap()
    .unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    bot
}

/// The next shutdown notice's seconds-left argument, skipping world traffic.
pub(super) async fn next_notice(bot: &mut Bot) -> Result<String, DisconnectReason> {
    timeout(WAIT, async {
        loop {
            match bot.recv().await {
                Ok(ServerMessage::Notice(notice)) => {
                    assert_eq!(notice.kind, "system");
                    assert_eq!(notice.text.as_deref(), Some(SHUTDOWN_NOTICE));
                    assert_eq!(notice.literal, None);
                    assert_eq!(notice.from, None);
                    assert_eq!(notice.args.len(), 1);
                    return Ok(notice.args.into_iter().next().unwrap());
                }
                Ok(ServerMessage::SystemMessage(message)) => {
                    panic!("the shutdown warning must be a Notice, not {message:?}");
                }
                Ok(_) => {}
                Err(BotError::Disconnected(reason)) => return Err(reason),
                Err(error) => panic!("{error}"),
            }
        }
    })
    .await
    .expect("no shutdown notice or disconnect within the wait")
}

/// Collects the remaining notices until the server disconnects the bot.
pub(super) async fn notices_until_disconnect(mut bot: Bot) -> (Vec<String>, DisconnectReason) {
    let mut notices = Vec::new();
    loop {
        match next_notice(&mut bot).await {
            Ok(seconds) => notices.push(seconds),
            Err(reason) => return (notices, reason),
        }
    }
}

fn last_saved(db: &Path, ids: &[u64]) -> Vec<i64> {
    let db = rusqlite::Connection::open(db).unwrap();
    ids.iter()
        .map(|id| {
            db.query_row(
                "SELECT last_saved_at FROM characters WHERE id = ?1",
                [i64::try_from(*id).unwrap()],
                |row| row.get(0),
            )
            .unwrap()
        })
        .collect()
}

fn mark_unsaved(db: &Path) {
    rusqlite::Connection::open(db)
        .unwrap()
        .execute("UPDATE characters SET last_saved_at = 1", [])
        .unwrap();
}

const LETTERS: [&str; 10] = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"];

#[tokio::test]
async fn srv_030_and_srv_031_report_live_metrics_for_two_zones() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let accounts = ["Vanguard", "Sentry", "Scout"];
    let zones = [1, 1, 2];
    let mut ids = Vec::new();
    let mut server = Running::start(
        work.path(),
        &release,
        "status_interval = \"1s\"\nshutdown_countdown = \"0s\"\n",
        &accounts,
        |db| {
            for ((account, hero), zone) in accounts.iter().zip(["Guard", "Soldier", "Ranger"]).zip(zones) {
                let account = db.get_account_by_name(account).unwrap().unwrap();
                let id = seed_character(db, account.id, 0, hero);
                let mut state = db.load_character(id).unwrap().unwrap().state;
                state.zone = zone;
                state.position = [24.0, 0.0, 24.0];
                state.hp = 100;
                db.save_character_state(id, &state).unwrap();
                ids.push(id);
            }
        },
    );

    let mut bots = Vec::new();
    for ((account, id), zone) in accounts.into_iter().zip(ids).zip(zones) {
        let mut bot = ticketed_world(server.addr, &server.tls, account).await;
        let enter = bot.select_character(id.0).await.unwrap();
        assert_eq!(enter.zone, zone);
        bot.zone_ready(zone).await.unwrap();
        bots.push(bot);
    }

    let has_zone_metrics = |line: &str| {
        line.contains("zone 1 characters 2 tick ")
            && line.contains("zone 2 characters 1 tick ")
            && !line.contains("tick -/-")
    };
    let deadline = Instant::now() + WAIT;
    loop {
        let log = server.log_text();
        if let Some(line) = log
            .lines()
            .find(|line| line.contains("event=\"status\"") && has_zone_metrics(line))
        {
            assert!(line.contains("dropped inputs 0 (overflow 0)"), "{line}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no status line with both zones:\n{log}"
        );
        sleep(Duration::from_millis(25)).await;
    }

    let deadline = Instant::now() + WAIT;
    loop {
        let report: StatusReport =
            serde_json::from_str(&succeeded(&server.cli(&["status", "--json"]))).unwrap();
        assert_eq!(report.worlds.len(), 1);
        let zones = &report.worlds[0].zones;
        assert_eq!(zones.len(), 2);
        for (zone, (id, count)) in zones.iter().zip([(1, 2), (2, 1)]) {
            assert_eq!((zone.id, zone.characters), (id, Some(count)));
            assert!(zone.available);
            assert_eq!(zone.queue_depth, Some(0));
            assert_eq!(zone.dropped_inputs, Some(0));
            assert_eq!(zone.input_overflow, Some(0));
        }
        let text = succeeded(&server.cli(&["status"]));
        if zones.iter().all(|zone| {
            matches!((zone.tick_mean_ms, zone.tick_worst_ms), (Some(mean), Some(worst)) if mean > 0.0 && worst >= mean)
        }) && has_zone_metrics(&text)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no tick times in status:\n{text}\n{report:?}"
        );
        sleep(Duration::from_millis(25)).await;
    }

    drop(bots);
    server.signal();
    assert!(server.exit_status(WAIT).await.success(), "{}", server.log_text());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t_srv_03_ten_clients_get_the_notice_are_saved_and_the_server_exits_zero() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let accounts: Vec<String> = LETTERS.iter().map(|letter| format!("Player{letter}")).collect();
    let names: Vec<&str> = accounts.iter().map(String::as_str).collect();
    // Long enough for one mark of SRV-003's countdown (60, 30, 10 and 5 s left) after its start.
    let mut server = Running::start(
        work.path(),
        &release,
        "shutdown_countdown = \"6s\"\n",
        &names,
        |_| {},
    );

    let mut bots = Vec::new();
    let mut ids = Vec::new();
    for (account, letter) in names.iter().zip(LETTERS) {
        let (bot, id, _) = enter_world(&server, account, &format!("Hero{letter}")).await;
        bots.push(bot);
        ids.push(id);
    }

    // Ticket handoff and world entry can finish before the reported connection states catch up.
    let json = timeout(WAIT, async {
        loop {
            let report: StatusReport =
                serde_json::from_str(&succeeded(&server.cli(&["status", "--json"]))).unwrap();
            if report.connections == bots.len()
                && report
                    .by_state
                    .iter()
                    .any(|state| state.state == "in_world" && state.count == bots.len())
            {
                break report;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("status did not show all clients in world after ticket handoff");
    assert_eq!(json.worlds[0].characters, 10);
    let status = succeeded(&server.cli(&["status"]));
    assert!(status.contains("connections 10 ("), "{status}");
    assert!(status.contains("in_world 10"), "{status}");
    assert!(status.contains("characters 10/1000"), "{status}");
    assert!(status.contains("storage queue "), "{status}");

    // A client still at login: `Notice` is not valid there, so it hears no countdown, only the
    // final `Disconnect { shutdown }`.
    let lobby = begin(server.addr, server.tls.clone()).await;

    // Make the shutdown save visible: no periodic save runs within the default 60 s interval.
    mark_unsaved(&server.db);
    server.signal();

    let mut clients = JoinSet::new();
    for bot in bots {
        clients.spawn(notices_until_disconnect(bot));
    }
    let lobby = tokio::spawn(notices_until_disconnect(lobby));
    while let Some(result) = clients.join_next().await {
        let (notices, reason) = result.unwrap();
        assert_eq!(reason, DisconnectReason::Shutdown);
        assert_eq!(notices, ["6", "5"], "every client hears every step");
    }
    let (notices, reason) = lobby.await.unwrap();
    assert_eq!(reason, DisconnectReason::Shutdown);
    assert!(notices.is_empty(), "no Notice outside the world: {notices:?}");

    let status = server.exit_status(WAIT).await;
    let log = server.log_text();
    assert!(status.success(), "exit {status:?}\n{log}");
    assert!(log.contains("shutdown countdown started"), "{log}");
    assert!(log.contains("cs-server stopped cleanly"), "{log}");
    let saved = last_saved(&server.db, &ids);
    assert!(
        saved.iter().all(|&at| at > 1),
        "every character is saved at shutdown: {saved:?}"
    );
    assert!(!server.socket().exists(), "the status socket is removed on exit");
}

#[tokio::test]
async fn srv_003_countdown_refuses_new_logins() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    config.server.shutdown_countdown = Duration::from_secs(3);
    seed(&config, &["Player", "Late"]);

    let server = Server::start(config).await.unwrap();
    let addr = server.login_addr().unwrap();
    let (mut world, _, _) = enter_world_at(addr, &tls, "Player", "Hero").await;
    let mut lobby = begin(addr, tls.clone()).await;
    let (start, started) = tokio::sync::oneshot::channel();
    let (skip, skipped) = tokio::sync::oneshot::channel();
    let shutdown = tokio::spawn(async move {
        started.await.unwrap();
        server.graceful_shutdown(async { skipped.await.unwrap() }).await
    });

    crate::network_support::with_paused_time(async {
        start.send(()).unwrap();
        assert_eq!(next_notice(&mut world).await, Ok("3".to_owned()));
        let mut late = connect(addr, tls).await;
        let rejected = late.hello(hello()).await.unwrap().unwrap_err();
        assert_eq!(rejected.reason, HelloRejectReason::Maintenance);
        let rejected = lobby.login("Late", PASSWORD).await.unwrap().unwrap_err();
        assert_eq!(rejected.reason, cs_bot::proto::LoginFailReason::Maintenance);
    })
    .await;
    // World entry and save processing can involve zone ticks. Keep them on the running clock.
    skip.send(()).unwrap();
    timeout(WAIT, shutdown).await.unwrap().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn srv_003_a_second_signal_skips_the_countdown_to_the_saves() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let mut server = Running::start(
        work.path(),
        &release,
        "shutdown_countdown = \"600s\"\nstatus_interval = \"1s\"\n",
        &["Lingerer"],
        |_| {},
    );
    let (mut bot, id, _) = enter_world(&server, "Lingerer", "Lingering").await;
    mark_unsaved(&server.db);

    // SRV-030: the status line is logged every interval with the live numbers.
    let deadline = Instant::now() + WAIT;
    loop {
        let log = server.log_text();
        if let Some(line) = log.lines().find(|line| {
            line.contains("event=\"status\"")
                && line.contains("connections 1 (")
                && line.contains("in_world 1")
        }) {
            assert!(line.contains("characters 1/1000"), "{line}");
            assert!(line.contains("storage queue "), "{line}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no status line with the client in world:\n{log}"
        );
        sleep(Duration::from_millis(100)).await;
    }

    let started = Instant::now();
    server.signal();
    assert_eq!(next_notice(&mut bot).await, Ok("600".to_owned()));
    server.signal();
    let (notices, reason) = notices_until_disconnect(bot).await;
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(reason, DisconnectReason::Shutdown);
    let status = server.exit_status(WAIT).await;
    assert!(status.success(), "{}", server.log_text());
    assert!(started.elapsed() < Duration::from_secs(60));
    assert!(last_saved(&server.db, &[id])[0] > 1);
    assert!(server.log_text().contains("skipping the rest of the countdown"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn srv_003_a_third_signal_exits_at_once_with_a_non_zero_status() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let mut server = Running::start(
        work.path(),
        &release,
        "shutdown_countdown = \"600s\"\n",
        &["Impatient"],
        |_| {},
    );
    let (mut bot, _, _) = enter_world(&server, "Impatient", "Hasty").await;

    // Keep the shutdown save waiting on the database lock.
    let blocker = rusqlite::Connection::open(&server.db).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();

    let wait_log = |needle: &str| {
        let deadline = Instant::now() + WAIT;
        while !server.log_text().contains(needle) {
            assert!(
                Instant::now() < deadline,
                "no {needle:?} in:\n{}",
                server.log_text()
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    };
    server.signal();
    assert_eq!(next_notice(&mut bot).await, Ok("600".to_owned()));
    server.signal();
    wait_log("skipping the rest of the countdown");
    wait_log("saving online characters");
    let started = Instant::now();
    server.signal();
    let status = server.exit_status(WAIT).await;
    let log = server.log_text();
    assert_eq!(status.code(), Some(3), "{log}");
    assert!(started.elapsed() < Duration::from_secs(10), "{log}");
    assert!(log.contains("saves in progress may be lost"), "{log}");
    assert!(!log.contains("cs-server stopped cleanly"), "{log}");
    blocker.execute_batch("ROLLBACK").unwrap();
}

#[test]
fn srv_031_a_failed_start_removes_the_socket_and_an_unsafe_directory_is_refused() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let db = work.path().join("ops.sqlite");
    let (config_path, _) = write_server_config(work.path(), &release, &db, "");
    let socket = work.path().join("run").join("cs-server.sock");
    let run = |port: u16| {
        cmd_with_clean_env()
            .args(["run", "--config"])
            .arg(&config_path)
            .args(["--set", &format!("login.port={port}")])
            .args(["--set", &format!("world.port={port}")])
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };

    // The socket is bound before the listeners; when a listener then fails, it is removed.
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let stderr = failed(&run(taken.local_addr().unwrap().port()));
    // SRV-001: the failure names the listener and the reason, which is also what the tests'
    // own starts look for when a parallel test took their port first.
    assert!(
        stderr.contains(&format!("could not listen on {}", taken.local_addr().unwrap())),
        "{stderr}"
    );
    assert!(
        stderr.to_ascii_lowercase().contains("address already in use"),
        "{stderr}"
    );
    assert!(
        socket.parent().unwrap().is_dir(),
        "the socket directory was created: {stderr}"
    );
    assert!(
        !socket.exists(),
        "the socket is removed after a failed start: {stderr}"
    );

    // A directory open to others is refused before the socket is touched.
    fs::set_permissions(socket.parent().unwrap(), fs::Permissions::from_mode(0o755)).unwrap();
    let stderr = failed(&run(free_port()));
    assert!(stderr.contains("open to group or others"), "{stderr}");
    assert!(stderr.contains("[server] status_socket"), "{stderr}");
    assert_eq!(fs::read_dir(socket.parent().unwrap()).unwrap().count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn srv_003_a_save_timeout_names_the_unsaved_characters_and_exits_two() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    // Saves fail fast on the held lock and keep retrying well past the shutdown bound.
    config.storage.busy_timeout = Duration::from_millis(25);
    config.storage.task.max_write_retries = 0;
    config.worlds[0].save_retry.initial = Duration::from_millis(20);
    config.worlds[0].save_retry.max = Duration::from_millis(100);
    config.worlds[0].save_retry.budget = Duration::from_secs(60);
    config.server.shutdown_save_timeout = Duration::from_secs(1);
    seed(&config, &["Stuck"]);
    let server = Server::start(config).await.unwrap();
    let login = server.login_addr().unwrap();
    let (_bot, id, _) = enter_world_at(login, &tls, "Stuck", "Stuckling").await;

    let db = rusqlite::Connection::open(&server.config().storage.path).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = Instant::now();
    let error = timeout(WAIT, server.shutdown()).await.unwrap().unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(
        matches!(&error, ServerError::SavesTimedOut { unsaved, .. } if *unsaved == [CharId(id)]),
        "{error}"
    );
    assert_eq!(error.exit_code(), 2);
    assert!(error.to_string().contains(&id.to_string()), "{error}");
    assert!(error.to_string().contains("shutdown_save_timeout"), "{error}");
    db.execute_batch("ROLLBACK").unwrap();
}

/// Sends raw bytes to the status socket and returns the response line.
fn raw_request(socket: &Path, bytes: &[u8]) -> serde_json::Value {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    // A request larger than the limit may be refused before it is all written.
    let _ = stream.write_all(bytes);
    // Read the one response line. After an oversized request the server closes with input
    // still unread, so the end of the stream may be a reset rather than a clean EOF.
    let mut reply = Vec::new();
    let mut byte = [0_u8; 1];
    while !reply.ends_with(b"\n") {
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => reply.extend_from_slice(&byte),
            Err(error) => panic!("{error} after {:?}", String::from_utf8_lossy(&reply)),
        }
    }
    serde_json::from_slice(&reply).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn srv_031_live_admin_commands_go_through_the_status_socket() {
    const NEW_PASSWORD: &str = "Sentinel live password 42";
    let release = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let mut server = Running::start(
        work.path(),
        &release,
        "shutdown_countdown = \"1s\"\n",
        &["Online", "Resting"],
        |sqlite| {
            let resting = sqlite.get_account_by_name("Resting").unwrap().unwrap();
            seed_character(sqlite, resting.id, 0, "Sleeper");
            let gone = seed_character(sqlite, resting.id, 1, "Gone");
            sqlite.delete_character(gone).unwrap();
        },
    );

    // The socket is owner-only, in an owner-only directory (SRV-031, specs/45 section 4).
    let socket = server.socket();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&socket), 0o600);
    assert_eq!(mode(socket.parent().unwrap()), 0o700);

    let (mut online, _, enter) = enter_world(&server, "Online", "Wanderer").await;
    let [x, y, z] = enter.position.map(|v| v.to_string());
    let zone = enter.zone.to_string();
    let move_args = |name: &'static str| {
        [
            "character",
            "move",
            name,
            "--zone",
            &zone,
            "--x",
            &x,
            "--y",
            &y,
            "--z",
            &z,
        ]
        .map(str::to_owned)
    };
    fn as_refs(args: &[String]) -> Vec<&str> {
        args.iter().map(String::as_str).collect()
    }

    // An online character is neither renamed nor moved.
    let refused = failed(&server.cli(&["character", "rename", "Wanderer", "Roamer"]));
    assert!(refused.contains("is online"), "{refused}");
    let refused = failed(&server.cli(&as_refs(&move_args("Wanderer"))));
    assert!(refused.contains("is online"), "{refused}");

    // Offline characters are, through the running server.
    let renamed = succeeded(&server.cli(&["character", "rename", "Sleeper", "Dreamer"]));
    assert!(renamed.contains("from Sleeper to Dreamer"), "{renamed}");
    let moved = succeeded(&server.cli(&as_refs(&move_args("Dreamer"))));
    assert!(moved.contains("moved character"), "{moved}");
    let restored = succeeded(&server.cli(&["character", "restore", "Gone"]));
    assert!(restored.contains("restored character"), "{restored}");

    let password_file = work.path().join("new-password.txt");
    fs::write(&password_file, format!("{NEW_PASSWORD}\n")).unwrap();
    let file = password_file.to_str().unwrap();
    let created = succeeded(&server.cli(&["account", "create", "Fresh", "--password-file", file]));
    assert!(created.contains("created account"), "{created}");
    succeeded(&server.cli(&["account", "set-password", "Resting", "--password-file", file]));
    let gm = succeeded(&server.cli(&["account", "set-gm", "Resting", "2"]));
    assert!(gm.contains("set gm_level=2"), "{gm}");
    succeeded(&server.cli(&["account", "unban", "Resting"]));
    for account in ["Fresh", "Resting"] {
        let mut client = begin(server.addr, server.tls.clone()).await;
        let ok = client.login(account, NEW_PASSWORD).await.unwrap().unwrap();
        if account == "Resting" {
            assert_eq!(ok.gm_level, 2);
        }
    }

    // ACC-006: banning an online account disconnects it with `banned`.
    succeeded(&server.cli(&["account", "ban", "Online", "--reason", "live test"]));
    loop {
        match timeout(WAIT, online.recv()).await.unwrap() {
            Ok(_) => {}
            Err(error) => {
                assert!(
                    matches!(error, BotError::Disconnected(DisconnectReason::Banned)),
                    "{error}"
                );
                break;
            }
        }
    }

    // The separate mall grant tag is unknown. Oversized and malformed requests are refused.
    let reply = raw_request(&socket, b"{\"command\":\"mall grant\"}\n");
    assert_eq!(reply["ok"], false);
    assert_eq!(reply["error"], "unknown command \"mall grant\"", "{reply}");
    let reply = raw_request(&socket, &vec![b'x'; 70 * 1024]);
    assert!(reply["error"].as_str().unwrap().contains("exceeds"), "{reply}");
    let reply = raw_request(&socket, b"{not json\n");
    assert!(reply["error"].as_str().unwrap().contains("malformed"), "{reply}");

    server.signal();
    let status = server.exit_status(WAIT).await;
    let log = server.log_text();
    assert!(status.success(), "{log}");

    // Every socket command is logged with the caller's uid, and never with a password.
    assert!(log.contains("event=\"ops_command\""), "{log}");
    {
        use std::os::unix::fs::MetadataExt as _;
        let own = fs::metadata(work.path()).unwrap().uid();
        assert!(log.contains(&format!("uid={own} ")), "{log}");
    }
    assert!(
        log.contains("account set-password \\\"Resting\\\"")
            || log.contains("account set-password \"Resting\""),
        "{log}"
    );
    assert!(log.contains("unknown command"), "{log}");
    assert!(!log.contains("Sentinel"), "a password reached the log");

    let sqlite = SqliteStorage::open_default(&server.db).unwrap();
    let all = sqlite.list_all_characters(Some(1), true, None, 100).unwrap();
    let named = |name: &str| all.iter().find(|ch| ch.name == name);
    assert!(named("Dreamer").is_some_and(|ch| !ch.is_deleted()));
    assert!(named("Sleeper").is_none());
    assert!(named("Gone").is_some_and(|ch| !ch.is_deleted()));
    assert!(named("Wanderer").is_some(), "the refused rename changed nothing");
    let banned = sqlite.get_account_by_name("Online").unwrap().unwrap();
    assert!(banned.ban.is_some());
}

#[tokio::test]
async fn gm_002_shutdown_refuses_a_signal_started_countdown() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let mut running = Running::start(
        work.path(),
        &release,
        "shutdown_countdown = '8s'\n",
        &["Director"],
        |db| {
            let account = db.get_account_by_name("Director").unwrap().unwrap();
            db.set_gm_level(account.id, cs_storage::GmLevel::Administrator)
                .unwrap();
        },
    );
    let (mut bot, _, _) = enter_world(&running, "Director", "DirectorHero").await;
    running.signal();
    assert_eq!(next_notice(&mut bot).await.unwrap(), "8");
    bot.gm_command("shutdown 0").unwrap();
    let result = timeout(WAIT, async {
        loop {
            if let ServerMessage::GmResult(result) = bot.recv().await.unwrap() {
                break result;
            }
        }
    })
    .await
    .unwrap();
    assert!(!result.ok);
    let left: u8 = result
        .text
        .strip_prefix("shutdown already in progress (")
        .unwrap()
        .strip_suffix("s left)")
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=8).contains(&left));
    running.signal();
    assert_eq!(notices_until_disconnect(bot).await.1, DisconnectReason::Shutdown);
    assert!(running.exit_status(WAIT).await.success());
}

#[tokio::test]
async fn t_css_18_clan_and_mail_cli_live_and_stopped() {
    use cs_storage::clans::{Clan, Member, Request as ClanRequest, Response};
    use cs_storage::world::{WorldRequest, WorldResponse};

    let release = build_synthetic_release(ReleaseOverrides::default());
    let temp = TempDir::new().unwrap();
    let mut running = Running::start(
        temp.path(),
        &release,
        "shutdown_countdown = '0s'\n",
        &["Founder", "Member"],
        |db| {
            let ids: Vec<_> = ["Founder", "Member"]
                .iter()
                .map(|name| {
                    let account = db.get_account_by_name(name).unwrap().unwrap();
                    seed_character(db, account.id, 0, name)
                })
                .collect();
            let submit = |request| db.world_request(&WorldRequest::Clan(Box::new(request))).unwrap();
            let mut clan = Clan::new(1, "Blue".into(), ids[0], 1, 5, 1);
            let member = |index: usize, id, duty| Member {
                character: ids[index],
                clan: id,
                name: ["Founder", "Member"][index].into(),
                level: 1,
                class: 1,
                duty,
                joined: 1,
                donated: 0,
                last_online: 1,
                note: String::new(),
            };
            let WorldResponse::Clan(Response::Created(id)) = submit(ClanRequest::Create {
                world: 1,
                clan: clan.clone(),
                chief: member(0, 0, 1),
                payment: None,
            }) else {
                panic!("failed to seed clan")
            };
            clan.id = id;
            submit(ClanRequest::Change {
                actor: None,
                change: cs_storage::clans::Change {
                    clan,
                    upsert: vec![member(1, id, 2)],
                    remove: vec![],
                    pending: vec![],
                    disband: None,
                    conflict_end: None,
                    alliances: Vec::new(),
                },
            });
        },
    );

    let output = |running: &Running, args: &[&str], text: &str| {
        let result = running.cli(args);
        assert!(
            result.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            String::from_utf8_lossy(&result.stdout).contains(text),
            "{args:?}: {result:?}"
        );
    };
    output(&running, &["clan", "list"], "Blue");
    output(&running, &["clan", "show", "Blue"], "Founder");
    output(&running, &["clan", "set-chief", "Blue", "Member"], "updated");
    output(&running, &["clan", "rename", "Blue", "Azure"], "Azure");
    output(&running, &["clan", "disband", "Azure"], "updated");
    output(&running, &["clan", "restore", "Azure"], "restored");
    output(&running, &["clan", "show", "Azure"], "Member");
    output(&running, &["mail", "purge"], "processed 0 expired letters");
    assert!(running.log_text().contains("mail purge world=1"));

    running.signal();
    assert!(running.exit_status(WAIT).await.success());
    output(&running, &["clan", "show", "Azure"], "Member");
    output(&running, &["clan", "rename", "Azure", "Silver"], "Silver");
    output(&running, &["clan", "disband", "Silver"], "updated");
    output(&running, &["clan", "restore", "Silver"], "restored");
    output(&running, &["clan", "list"], "Silver");
    output(&running, &["mail", "purge"], "processed 0 expired letters");
}

/// Seeds the clan `name` with `chief` as its chief and `member` as an ordinary member.
fn seed_clan(
    db: &SqliteStorage,
    name: &str,
    chief: (cs_storage::CharId, &str),
    member: (cs_storage::CharId, &str),
) {
    use cs_storage::clans::{Change, Clan, Member, Request as ClanRequest, Response};
    use cs_storage::world::{WorldRequest, WorldResponse};
    let submit = |request| db.world_request(&WorldRequest::Clan(Box::new(request))).unwrap();
    let entry = |(character, name): (cs_storage::CharId, &str), clan, duty| Member {
        character,
        clan,
        name: name.into(),
        level: 1,
        class: 1,
        duty,
        joined: 1,
        donated: 0,
        last_online: 1,
        note: String::new(),
    };
    let mut clan = Clan::new(1, name.into(), chief.0, 1, 5, 1);
    let WorldResponse::Clan(Response::Created(id)) = submit(ClanRequest::Create {
        world: 1,
        clan: clan.clone(),
        chief: entry(chief, 0, 1),
        payment: None,
    }) else {
        panic!("failed to seed clan")
    };
    clan.id = id;
    submit(ClanRequest::Change {
        actor: None,
        change: Change {
            clan,
            upsert: vec![entry(member, id, 2)],
            remove: vec![],
            pending: vec![],
            disband: None,
            conflict_end: None,
            alliances: Vec::new(),
        },
    });
}

/// T-SRV-02 (SRV-002): every administrative command, once through a running server (its status
/// socket, or a shared read for the read-only listings) and once on the stopped server's
/// database, with the effects read back from storage at the end.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t_srv_02_every_admin_command_live_and_stopped() {
    const FIRST: &str = "Matrix password one 11";
    const SECOND: &str = "Matrix password two 22";
    let release = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let mut running = Running::start(
        work.path(),
        &release,
        "shutdown_countdown = '0s'\n",
        &[
            "Walker", "Keeper1", "Keeper2", "Founder1", "Member1", "Founder2", "Member2",
        ],
        |db| {
            for phase in ["1", "2"] {
                let keeper = db
                    .get_account_by_name(&format!("Keeper{phase}"))
                    .unwrap()
                    .unwrap();
                seed_character(db, keeper.id, 0, &format!("Idle{phase}"));
                let doomed = seed_character(db, keeper.id, 1, &format!("Doomed{phase}"));
                db.delete_character(doomed).unwrap();
            }
            for (clan, phase) in [("Blue", "1"), ("Red", "2")] {
                let [founder, member] = [format!("Founder{phase}"), format!("Member{phase}")].map(|name| {
                    let account = db.get_account_by_name(&name).unwrap().unwrap();
                    seed_character(db, account.id, 0, &name)
                });
                seed_clan(
                    db,
                    clan,
                    (founder, &format!("Founder{phase}")),
                    (member, &format!("Member{phase}")),
                );
            }
        },
    );
    let first = work.path().join("first.pw");
    let second = work.path().join("second.pw");
    fs::write(&first, format!("{FIRST}\n")).unwrap();
    fs::write(&second, format!("{SECOND}\n")).unwrap();
    let (first, second) = (first.to_str().unwrap(), second.to_str().unwrap());

    // A walkable point for `character move`, taken from a live character's arrival.
    let (walker, _, enter) = enter_world(&running, "Walker", "Walking").await;
    let [x, y, z] = enter.position.map(|v| v.to_string());
    let zone = enter.zone.to_string();

    let clan_names = [("Blue", "Azure"), ("Red", "Crimson")];
    for (phase, (clan, renamed)) in ["1", "2"].into_iter().zip(clan_names) {
        let live = phase == "1";
        let fresh = format!("Fresh{phase}");
        let (idle, napper, doomed) = (
            format!("Idle{phase}"),
            format!("Napper{phase}"),
            format!("Doomed{phase}"),
        );
        let run = |args: &[&str], expected: &str| {
            let stdout = succeeded(&running.cli(args));
            assert!(stdout.contains(expected), "{args:?} (phase {phase}): {stdout}");
            stdout
        };

        // account create | list | set-password | ban | unban | set-gm
        run(
            &["account", "create", &fresh, "--password-file", first],
            "created account",
        );
        run(&["account", "list"], &fresh);
        run(
            &["account", "set-password", &fresh, "--password-file", second],
            "updated password",
        );
        run(
            &["account", "ban", &fresh, "--until", "1h", "--reason", "matrix"],
            "banned account",
        );
        let listed = run(&["account", "list"], &fresh);
        let row = listed.lines().find(|line| line.contains(&fresh)).unwrap();
        assert!(row.contains("yes (") && row.contains("matrix"), "{row}");
        run(&["account", "unban", &fresh], "unbanned account");
        run(&["account", "set-gm", &fresh, "2"], "set gm_level=2");
        let listed = run(&["account", "list"], &fresh);
        let row = listed.lines().find(|line| line.contains(&fresh)).unwrap();
        assert!(row.contains("\t2\tno\t"), "{row}");

        // character list | rename | move | restore
        let listed = run(&["character", "list"], &idle);
        assert!(!listed.contains(&doomed), "{listed}");
        run(&["character", "rename", &idle, &napper], "from");
        run(
            &[
                "character",
                "move",
                &napper,
                "--zone",
                &zone,
                "--x",
                &x,
                "--y",
                &y,
                "--z",
                &z,
                "--heading",
                "0.5",
            ],
            "moved character",
        );
        run(&["character", "restore", &doomed], "restored character");
        let listed = run(&["character", "list"], &napper);
        assert!(listed.contains(&doomed) && !listed.contains(&idle), "{listed}");

        // check-content reads only the release; migrate never runs under a running server.
        run(&["check-content"], "0 problem(s)");
        if live {
            let refused = failed(&running.cli(&["migrate"]));
            assert!(refused.contains("is locked by a running server"), "{refused}");
        } else {
            run(&["migrate"], "up to date");
        }

        // clan list | show | set-chief | rename | disband | restore, then mail purge.
        let member = format!("Member{phase}");
        run(&["clan", "list"], clan);
        run(&["clan", "show", clan], &format!("Founder{phase}"));
        run(&["clan", "set-chief", clan, &member], "updated");
        run(&["clan", "rename", clan, renamed], renamed);
        run(&["clan", "disband", renamed], "updated");
        run(&["clan", "restore", renamed], "restored");
        // A restored clan keeps only its chief (GM-002), now the member.
        let shown = run(&["clan", "show", renamed], &member);
        assert!(!shown.contains(&format!("Founder{phase} (id")), "{shown}");
        run(&["mail", "purge"], "processed 0 expired letters");

        // mall show | grant | take | set
        let points = |n: u64| format!("{fresh} has {n} mall points");
        run(&["mall", "show", &fresh], &points(0));
        run(
            &["mall", "grant", &fresh, "40", "--reason", "matrix"],
            &points(40),
        );
        run(&["mall", "take", &fresh, "15"], &points(25));
        run(&["mall", "set", &fresh, "7"], &points(7));
        run(&["mall", "show", &fresh], &points(7));

        if live {
            running.signal();
            assert!(
                running.exit_status(WAIT).await.success(),
                "{}",
                running.log_text()
            );
        }
    }
    drop(walker);

    // The live write commands went through the status socket, without a password.
    let log = running.log_text();
    for command in [
        "account create \"Fresh1\"",
        "account set-password \"Fresh1\"",
        "account ban \"Fresh1\"",
        "account unban \"Fresh1\"",
        "account set-gm \"Fresh1\" 2",
        "character rename \"Idle1\"",
        "character move \"Napper1\"",
        "character restore \"Doomed1\"",
        "clan ",
        "mail purge world=1",
        "mall \"Fresh1\" None",
        "mall \"Fresh1\" Some(Grant(40))",
    ] {
        assert!(
            log.lines().any(|line| line.contains("event=\"ops_command\"")
                && line.contains(&format!("command={command}"))
                && line.contains("ok=true")),
            "{command} did not go through the socket:\n{log}"
        );
    }
    assert!(!log.contains("Matrix password"), "a password reached the log");

    let sqlite = SqliteStorage::open_default(&running.db).unwrap();
    for phase in ["1", "2"] {
        let account = sqlite
            .get_account_with_hash_by_name(&format!("Fresh{phase}"))
            .unwrap()
            .unwrap();
        assert!(password::verify(SECOND, &account.password_hash).unwrap());
        assert!(account.account.ban.is_none());
        assert_eq!(account.account.gm_level, cs_storage::GmLevel::GameMaster);
        let all = sqlite.list_all_characters(Some(1), true, None, 100).unwrap();
        let napper = all.iter().find(|ch| ch.name == format!("Napper{phase}")).unwrap();
        assert_eq!(napper.state.zone.to_string(), zone);
        assert!((napper.state.heading - 0.5).abs() < 1e-6);
        assert!(all.iter().all(|ch| ch.name != format!("Idle{phase}")));
        let doomed = all.iter().find(|ch| ch.name == format!("Doomed{phase}")).unwrap();
        assert!(!doomed.is_deleted());
    }
}

/// SRV-022 (specs/4E IXS-049): a sealed character whose item is gone and a sealed item whose
/// character is not sealed in it are each logged at start-up, and the server still starts and
/// serves logins.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn srv_022_startup_logs_broken_seal_links_and_still_starts() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let db_path = work.path().join("ops.sqlite");
    let ids = std::cell::Cell::new((0, 0));
    let mut running = Running::start(
        work.path(),
        &release,
        "shutdown_countdown = '0s'\n",
        &["Holder", "Player"],
        |db| {
            let holder = db.get_account_by_name("Holder").unwrap().unwrap();
            let sealed = seed_character(db, holder.id, 0, "Sealed");
            let unsealed = seed_character(db, holder.id, 1, "Unsealed");
            ids.set((sealed.as_u64(), unsealed.as_u64()));
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            // `Sealed` is sealed in serial 900, which exists nowhere; serial 901 claims to hold
            // `Unsealed`, which is not sealed.
            conn.execute_batch(&format!(
                "UPDATE characters SET account_id = NULL, slot = NULL, sealed_in = 900 WHERE id = {};
                 INSERT INTO sealed_items (serial, character) VALUES (901, {});",
                sealed.as_u64(),
                unsealed.as_u64()
            ))
            .unwrap();
        },
    );
    let (sealed, unsealed) = ids.get();

    // Started: a login still works.
    let mut client = begin(running.addr, running.tls.clone()).await;
    client.login("Player", PASSWORD).await.unwrap().unwrap();
    drop(client);

    running.signal();
    assert!(running.exit_status(WAIT).await.success());
    let log = running.log_text();
    let warned = |kind: &str, character: u64, serial: u64| {
        log.lines().any(|line| {
            line.contains("WARN")
                && line.contains("character seal consistency check")
                && line.contains(kind)
                && line.contains(&format!("({character})"))
                && line.contains(&format!("serial: {serial}"))
        })
    };
    assert!(warned("MissingItem", sealed, 900), "{log}");
    assert!(warned("UnlinkedItem", unsealed, 901), "{log}");
    let ready = log.find("cs-server ready").unwrap();
    assert!(
        log.find("character seal consistency check").unwrap() < ready,
        "{log}"
    );
}

/// ACC-008: login, logout, failed logins, bans and GM-level changes are each logged with the
/// account, an IP address and the time; passwords and tickets never are (ARCH-123). Bans and GM
/// changes come from an operator, so they carry the address the account last logged in from.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn acc_008_login_logout_failures_bans_and_gm_changes_are_attributed() {
    const WRONG: &str = "Wrong guess sentinel 77";
    let release = build_synthetic_release(ReleaseOverrides::default());
    let work = TempDir::new().unwrap();
    let mut running = Running::start(
        work.path(),
        &release,
        "shutdown_countdown = '0s'\n",
        &["Logger", "Target", "Never"],
        |_| {},
    );

    // A login, a ticket, and the logout when the connection closes.
    let mut logger = begin(running.addr, running.tls.clone()).await;
    logger.login("Logger", PASSWORD).await.unwrap().unwrap();
    let ticket = logger.select_server(1).await.unwrap().ticket;
    drop(logger);

    // Failed logins: two accounts from one address, and a name that does not exist.
    for (account, password) in [
        ("Logger", WRONG),
        ("Logger", WRONG),
        ("Target", WRONG),
        ("Nobody", WRONG),
    ] {
        let mut client = begin(running.addr, running.tls.clone()).await;
        assert!(client.login(account, password).await.unwrap().is_err());
    }

    // An online account banned by the operator is disconnected; its GM level changes after.
    let mut target = begin(running.addr, running.tls.clone()).await;
    target.login("Target", PASSWORD).await.unwrap().unwrap();
    succeeded(&running.cli(&["account", "ban", "Target", "--reason", "audit"]));
    loop {
        match timeout(WAIT, target.recv()).await.unwrap() {
            Ok(_) => {}
            Err(error) => {
                assert!(
                    matches!(error, BotError::Disconnected(DisconnectReason::Banned)),
                    "{error}"
                );
                break;
            }
        }
    }
    succeeded(&running.cli(&["account", "unban", "Target"]));
    succeeded(&running.cli(&["account", "set-gm", "Target", "1"]));
    succeeded(&running.cli(&["account", "set-gm", "Never", "1"]));

    // Failed logins are written once a minute and at shutdown.
    running.signal();
    assert!(running.exit_status(WAIT).await.success());
    let log = running.log_text();
    let line = |event: &str, account: &str| -> String {
        let lines: Vec<_> = log
            .lines()
            .filter(|line| {
                line.contains(&format!("event=\"{event}\""))
                    && (line.contains(&format!("account=\"{account}\""))
                        || line.contains(&format!("account={account} ")))
            })
            .collect();
        assert_eq!(lines.len(), 1, "{event} {account}:\n{log}");
        lines[0].to_owned()
    };
    let timed = |line: &str| {
        assert!(line.contains(" time="), "{line}");
    };
    for (event, account) in [
        ("login", "Logger"),
        ("logout", "Logger"),
        ("login", "Target"),
        ("login_ban", "Target"),
        ("account_ban", "Target"),
        ("account_unban", "Target"),
        ("account_set_gm", "Target"),
    ] {
        let line = line(event, account);
        assert!(line.contains("ip=127.0.0.1"), "{line}");
        timed(&line);
    }
    let never = line("account_set_gm", "Never");
    assert!(never.contains("ip=none"), "{never}");
    timed(&never);
    for (account, count) in [("Logger", 2), ("Target", 1), ("Nobody", 1)] {
        let line = line("login_failure", account);
        assert!(line.contains(" ip=127.0.0.1"), "{line}");
        assert!(line.contains(&format!("count={count}")), "{line}");
        assert!(line.contains(" time=") && line.contains(" last_time="), "{line}");
    }

    // Neither the passwords nor the ticket reach the log, in any encoding.
    assert!(
        !log.contains(PASSWORD) && !log.contains(WRONG),
        "a password reached the log"
    );
    let hex: String = ticket.iter().map(|byte| format!("{byte:02x}")).collect();
    assert!(!log.contains(&hex), "the ticket reached the log");
    assert!(
        !log.contains(&format!("{ticket:?}")),
        "the ticket reached the log"
    );
    assert!(
        !log.contains(&STANDARD.encode(&ticket)),
        "the ticket reached the log"
    );
}
