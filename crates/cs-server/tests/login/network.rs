use std::net::{Ipv4Addr, SocketAddr};
use std::time::Instant;

use cs_bot::{
    Bot, BotError, BotTls,
    proto::{
        ClientMessage, CreateAccount, CreateAccountReason, DisconnectReason, Extension, Hello,
        HelloRejectReason, Login, LoginFailReason, PROTOCOL_VERSION, Platform, ProtocolVersion, Role,
        SelectServer, ServerMessage, WorldPopulation, WorldStatus,
    },
};
use cs_pack_core::BlobHash;
use cs_server::login::TicketError;
use rcgen::PublicKeyData;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};
use tracing::instrument::WithSubscriber as _;

use super::{
    AccountId, BuiltRelease, Clock, Duration, ReleaseOverrides, STANDARD, Server, ServerConfig,
    SqliteStorage, Storage, TEST_REALM, TempDir, build_synthetic_release, cmd_with_clean_env, fs, password,
    seed_character, write_server_config,
};
use base64::Engine as _;
use cs_storage::SystemClock;

pub(super) const PASSWORD: &str = "test account password";
const BAD_PASSWORD: &str = "incorrect test password";
use super::WAIT;
// Both hash-budget tests use 25 connections and one can reconnect for registration.
const LOGIN_FLOOD_LIMITS: &str =
    "[limits]\nmax_connections_per_ip = 26\nnew_connections_per_ip_per_minute = 26\n";

pub(super) fn write_identity(dir: &std::path::Path) {
    let identity = rcgen::generate_simple_self_signed(vec!["login.synthetic.test".into()]).unwrap();
    fs::write(dir.join("server.crt"), identity.cert.pem()).unwrap();
    fs::write(dir.join("server.key"), identity.signing_key.serialize_pem()).unwrap();
}

pub(super) fn fixture(release: &BuiltRelease) -> (TempDir, std::path::PathBuf, ServerConfig, BotTls) {
    fixture_with_toml(release, "")
}

pub(super) fn fixture_with_toml(
    release: &BuiltRelease,
    extra_toml: &str,
) -> (TempDir, std::path::PathBuf, ServerConfig, BotTls) {
    let work = TempDir::new().unwrap();
    let db = work.path().join("login.sqlite");
    let (path, _) = write_server_config(work.path(), release, &db, extra_toml);
    let mut config = ServerConfig::load(Some(&path), &[]).unwrap();
    // Under full-workspace load the disk can stall past SQLite's 250 ms default busy timeout. Tests aren't
    // measuring that, so give storage room.
    config.storage.busy_timeout = std::time::Duration::from_secs(10);
    let key = rcgen::KeyPair::from_pem(&fs::read_to_string(&config.tls.key_file).unwrap()).unwrap();
    let spki = key.subject_public_key_info();
    let hash = ring::digest::digest(&ring::digest::SHA256, &spki);
    let pin = STANDARD.encode(hash.as_ref());
    (work, path, config, BotTls::pinned(&[&pin]).unwrap())
}

pub(super) fn seed(config: &ServerConfig, names: &[&str]) {
    let sqlite = SqliteStorage::open_default(&config.storage.path).unwrap();
    let hash = password::hash(PASSWORD, &config.login.password_hash).unwrap();
    for name in names {
        sqlite.create_account(name, &hash).unwrap();
    }
}

/// Resolves once `server` has released `account`: its last session's final save and transport
/// teardown have finished. A client hears its departure (`CompanionGone`, `Disconnect`) before
/// then, and a `Login` while that save runs is answered `already_online` (SES-003), so a test
/// that logs straight back in waits here first.
#[cfg(feature = "test-hooks")]
pub(super) async fn released(server: &Server, account: &str) {
    let id = SqliteStorage::open_default(&server.config().storage.path)
        .unwrap()
        .get_account_by_name(account)
        .unwrap()
        .expect("no such account")
        .id;
    let sessions = server.sessions().unwrap();
    timeout(WAIT, async {
        match sessions.claim(id).await {
            Ok(lease) => drop(lease),
            Err(existing) => existing.wait_finished().await,
        }
    })
    .await
    .expect("the server did not release the account");
}

pub(super) fn hello() -> Hello {
    Bot::hello_request("0.1.0", Platform::Linux, TEST_REALM, Role::Login)
}

pub(super) async fn connect(addr: SocketAddr, tls: BotTls) -> Bot {
    timeout(WAIT, Bot::connect(addr, "login.synthetic.test", tls))
        .await
        .unwrap()
        .unwrap()
}

pub(super) async fn begin(addr: SocketAddr, tls: BotTls) -> Bot {
    let mut client = connect(addr, tls).await;
    timeout(WAIT, client.hello(hello()))
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    client
}

pub(super) async fn closed(client: &mut Bot, reason: DisconnectReason) {
    assert!(
        matches!(timeout(WAIT, client.recv_without_social_notices()).await.unwrap(), Err(BotError::Disconnected(actual)) if actual == reason)
    );
}

/// The account and address [`solo_login`] uses to measure this machine's unloaded login time.
const BASELINE_ACCOUNT: &str = "Baseline";

/// Measures one `Login` through `LoginOk` from its own address with no flood running: the time a
/// password hash and a round trip take on this machine right now.
async fn solo_login(addr: SocketAddr, tls: BotTls) -> Duration {
    let from = SocketAddr::from((Ipv4Addr::new(127, 0, 0, 4), 0));
    let mut client = Bot::connect_from(addr, "login.synthetic.test", tls, from)
        .await
        .unwrap();
    client.hello(hello()).await.unwrap().unwrap();
    let request = ClientMessage::Login(Login {
        account: BASELINE_ACCOUNT.to_owned(),
        password: PASSWORD.to_owned(),
    });
    let started = Instant::now();
    client.send(request).unwrap();
    let reply = timeout(WAIT, client.recv()).await.unwrap().unwrap();
    assert!(matches!(reply, ServerMessage::LoginOk(_)), "{reply:?}");
    started.elapsed()
}

/// T-ACC-02's "within 1 s", scaled to the machine: a flood that starved the healthy login would
/// queue it behind hundreds of password hashes, far beyond four unloaded logins. On an idle
/// machine (an unloaded login well under 0.25 s) the bound is exactly 1 s; under a loaded
/// parallel gate it grows with the measured cost instead of failing on the machine's load.
fn healthy_budget(solo: Duration) -> Duration {
    Duration::from_secs(1).max(solo * 4)
}

async fn healthy_login_during_flood(client: &mut Bot, solo: Duration) {
    let request = ClientMessage::Login(Login {
        account: "Allowed".to_owned(),
        password: PASSWORD.to_owned(),
    });
    let (reply, elapsed) = timeout(WAIT, async {
        // The client has already completed TLS and Hello. Measure Login through LoginOk.
        let started = Instant::now();
        client.send(request).unwrap();
        let reply = client.recv().await.unwrap();
        (reply, started.elapsed())
    })
    .await
    .expect("healthy login did not get a reply");
    assert!(matches!(reply, ServerMessage::LoginOk(_)), "{reply:?}");
    let budget = healthy_budget(solo);
    assert!(
        elapsed <= budget,
        "T-ACC-02: healthy login took {elapsed:?} (budget {budget:?}, unloaded login {solo:?})"
    );
}

#[tokio::test]
async fn t_ses_01_login_world_list_and_ticket_over_pinned_tls() {
    let release = build_synthetic_release(ReleaseOverrides {
        sign_with_realm_file: true,
        ..Default::default()
    });
    let (_work, _, mut config, tls) = fixture(&release);
    seed(&config, &["Player"]);
    let sqlite = SqliteStorage::open_default(&config.storage.path).unwrap();
    let account = sqlite.get_account_by_name("Player").unwrap().unwrap();
    seed_character(&sqlite, account.id, 0, "First");
    seed_character(&sqlite, account.id, 1, "Second");
    drop(sqlite);
    config.worlds[0].capacity = 10;
    config.worlds[0].port = config.login.port;
    let mut closed_world = config.worlds[0].clone();
    closed_world.address = "127.0.0.2".into();
    closed_world.port = 0;
    closed_world.id = 2;
    closed_world.name = "Closed World".into();
    closed_world.status = cs_server::config::WorldStatus::Locked;
    config.worlds.push(closed_world);
    let mut maintenance_world = config.worlds[0].clone();
    maintenance_world.address = "127.0.0.3".into();
    maintenance_world.port = 0;
    maintenance_world.id = 3;
    maintenance_world.status = cs_server::config::WorldStatus::Maintenance;
    config.worlds.push(maintenance_world);

    let server = Server::start(config).await.unwrap();
    let addr = server.login_addr().unwrap();
    let wrong_pin = STANDARD.encode([0u8; 32]);
    let other_tls = BotTls::pinned(&[&wrong_pin]).unwrap();
    assert!(
        Bot::connect(addr, "login.synthetic.test", other_tls)
            .await
            .is_err()
    );
    let mut client = connect(addr, tls.clone()).await;
    let ok = client
        .hello(Hello {
            protocol: ProtocolVersion {
                minor: PROTOCOL_VERSION.minor + 1,
                ..PROTOCOL_VERSION
            },
            extensions: vec![Extension {
                name: "unsupported".into(),
                version: ProtocolVersion { major: 1, minor: 7 },
            }],
            ..hello()
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ok.protocol, PROTOCOL_VERSION);
    assert!(ok.extensions.is_empty());
    assert_eq!(ok.realm_name, "Synthetic Test");
    assert_eq!(
        ok.content_release,
        server.content().release_identity().release.get()
    );
    let stored = fs::read(release.root.join("channels/live.release")).unwrap();
    assert_eq!(ok.release_hash, *BlobHash::digest(&stored).as_bytes());
    assert_eq!(ok.motd, None);

    // SES-002 is a client decision based on HelloOk.
    let mut outdated = connect(addr, tls.clone()).await;
    let remote = outdated.hello(hello()).await.unwrap().unwrap();
    let installed_release = 2;
    assert_ne!(remote.content_release, installed_release);
    outdated.close(DisconnectReason::Version);
    closed(&mut outdated, DisconnectReason::Version).await;

    let logged_in = client.login("pLaYeR", PASSWORD).await.unwrap().unwrap();
    assert_eq!(logged_in.account_id, account.id.0);
    assert_eq!(logged_in.gm_level, 0);
    let updated = server
        .storage()
        .get_account_by_id(account.id)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert!(updated.last_login_at.is_some());

    let list = client.server_list().await.unwrap();
    assert_eq!(list.worlds.len(), 3);
    assert_eq!(list.worlds[0].id, 1);
    assert_eq!(list.worlds[0].name, "Synthetic World");
    assert_eq!(list.worlds[0].population, WorldPopulation::Low);
    assert_eq!(list.worlds[0].status, WorldStatus::Open);
    assert_eq!(list.worlds[0].characters, 2);
    assert_eq!(list.worlds[1].id, 2);
    assert_eq!(list.worlds[1].status, WorldStatus::Locked);
    assert_eq!(list.worlds[1].characters, 0);
    assert_eq!(list.worlds[2].status, WorldStatus::Maintenance);

    let mut world = connect(addr, tls.clone()).await;
    world
        .hello(Hello {
            role: Role::World,
            ..hello()
        })
        .await
        .unwrap()
        .unwrap();
    world
        .send(ClientMessage::Login(Login {
            account: "Player".into(),
            password: PASSWORD.into(),
        }))
        .unwrap();
    closed(&mut world, DisconnectReason::ProtocolError).await;

    let ticket = client.select_server(1).await.unwrap();
    assert_eq!(ticket.ticket.len(), 32);
    assert_eq!(ticket.host, "127.0.0.1");
    assert_eq!(ticket.port, addr.port());
    assert_eq!(ticket.expires_in, 30);
    let store = server.tickets().unwrap();
    let ip = addr.ip();
    assert_eq!(
        store.consume(&ticket.ticket, "127.0.0.7".parse().unwrap()),
        Err(TicketError::WrongIp)
    );
    assert_eq!(store.consume([0u8; 32], ip), Err(TicketError::Forged));
    assert_eq!(store.consume(&ticket.ticket, ip), Ok(account.id));
    assert_eq!(store.consume(&ticket.ticket, ip), Err(TicketError::Used));

    // Use the raw step to observe which end closes after flushing the second ticket.
    drop(client);
    let mut client = begin(addr, tls).await;
    let ok = timeout(WAIT, async {
        loop {
            match client.login("Player", PASSWORD).await.unwrap() {
                Ok(ok) => break ok,
                Err(failure) => assert_eq!(failure.reason, LoginFailReason::AlreadyOnline),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(ok.account_id, account.id.0);
    client
        .send(ClientMessage::SelectServer(SelectServer { world: 1 }))
        .unwrap();
    assert!(matches!(
        client.recv().await.unwrap(),
        ServerMessage::WorldTicket(_)
    ));
    closed(&mut client, DisconnectReason::Other).await;
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn ses_002_hello_distinguishes_same_number_with_different_release_bytes() {
    use cs_pack_core::{SecretKey, sign_release};

    let key = SecretKey::generate().unwrap();
    let release = build_synthetic_release(ReleaseOverrides {
        signing_key: Some(&key),
        ..Default::default()
    });
    let (_work, _, mut config, tls) = fixture(&release);
    config.content.release_dir = Some(release.root.clone());
    let path = release.root.join("channels/live.release");
    let original = fs::read(&path).unwrap();
    let mut json = zstd::stream::decode_all(original.as_slice()).unwrap();
    json.push(b'\n');
    let stored = zstd::bulk::compress(&json, 1).unwrap();
    fs::write(&path, &stored).unwrap();
    fs::write(
        path.with_extension("release.sig"),
        sign_release(&stored, &[&key]).unwrap(),
    )
    .unwrap();

    let server = Server::start(config).await.unwrap();
    let mut client = connect(server.login_addr().unwrap(), tls).await;
    let remote = client.hello(hello()).await.unwrap().unwrap();
    let same_number = server.content().release_identity().release.get();
    assert_eq!(
        (remote.content_release, remote.release_hash.as_slice()),
        (same_number, BlobHash::digest(&stored).as_bytes().as_slice())
    );
    assert_ne!(
        (remote.content_release, remote.release_hash.as_slice()),
        (same_number, BlobHash::digest(&original).as_bytes().as_slice())
    );
    server.shutdown().await.unwrap();
}

#[cfg(feature = "dev-plaintext")]
#[tokio::test]
async fn ver_007_duplicate_hello_extensions_close_with_protocol_error() {
    use cs_bot::proto::{DEFAULT_PRE_LOGIN_FRAME_LIMIT, Direction, Disconnect, FrameReader, FrameWriter};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, _) = fixture(&release);
    config.tls.dev_plaintext = true;
    let server = Server::start(config).await.unwrap();

    let first = [1, 0, b'x', 1, 0, 0, 0];
    let message = ClientMessage::Hello(Hello {
        extensions: vec![Extension {
            name: "x".into(),
            version: ProtocolVersion { major: 1, minor: 0 },
        }],
        ..hello()
    });
    let mut body = message.encode(0).unwrap();
    let count_at = body.len() - first.len() - 2;
    assert_eq!(&body[count_at..], &[&[1, 0], first.as_slice()].concat());
    body[count_at] = 2;
    body.extend_from_slice(&[1, 0, b'x', 1, 0, 1, 0]);
    let wire = FrameWriter::new(Direction::ClientToServer, DEFAULT_PRE_LOGIN_FRAME_LIMIT)
        .write(message.id(), &body)
        .unwrap();

    let received = timeout(WAIT, async {
        let mut socket = TcpStream::connect(server.login_addr().unwrap()).await.unwrap();
        socket.write_all(&wire).await.unwrap();
        let mut reader = FrameReader::new(Direction::ServerToClient, DEFAULT_PRE_LOGIN_FRAME_LIMIT);
        let mut chunk = [0; 256];
        loop {
            let count = socket.read(&mut chunk).await.unwrap();
            assert_ne!(count, 0, "connection closed before Disconnect");
            if let Some(frame) = reader.read(&mut &chunk[..count]).unwrap() {
                break ServerMessage::decode(frame.id, &frame.body, 0).unwrap();
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        received,
        ServerMessage::Disconnect(Disconnect {
            reason: DisconnectReason::ProtocolError,
            detail: None,
        })
    );
    server.shutdown().await.unwrap();
}

/// T-VER-01 live: a client one minor ahead of the server, then a server one minor ahead of the
/// client. Both sessions negotiate the lower minor (VER-004) and run from login to world entry with
/// every frame decoded at that minor, so nothing newer reaches either peer; a 2.0 client is refused.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_ver_01_unequal_minors_negotiate_the_lower_both_ways() {
    use cs_bot::proto::{CreateCharacter, CreateCharacterReason};

    let release = build_synthetic_release(ReleaseOverrides::default());
    let current = PROTOCOL_VERSION;
    let newer = ProtocolVersion {
        minor: current.minor + 1,
        ..current
    };
    // (client's Hello, server's advertised minor)
    for (client_version, server_minor) in [(newer, None), (current, Some(newer.minor))] {
        let (_work, _, mut config, tls) = fixture(&release);
        config.protocol_minor_for_test = server_minor;
        let server_version = ProtocolVersion {
            minor: server_minor.unwrap_or(current.minor),
            ..current
        };
        assert_ne!(client_version, server_version);
        seed(&config, &["Versioned"]);
        let server = Server::start(config).await.unwrap();
        let negotiated = |bot: &Bot, ok: &cs_bot::proto::HelloOk| {
            assert_eq!(ok.protocol, server_version);
            assert_eq!(bot.protocol_minor(), current.minor);
        };

        let mut login = connect(server.login_addr().unwrap(), tls.clone()).await;
        let ok = timeout(
            WAIT,
            login.hello(Hello {
                protocol: client_version,
                ..hello()
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        negotiated(&login, &ok);
        timeout(WAIT, login.login("Versioned", PASSWORD))
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            !timeout(WAIT, login.server_list())
                .await
                .unwrap()
                .unwrap()
                .worlds
                .is_empty()
        );
        let ticket = timeout(WAIT, login.select_server(1)).await.unwrap().unwrap();

        let mut world = connect(server.world_addr(1).unwrap(), tls.clone()).await;
        let ok = timeout(
            WAIT,
            world.hello(Hello {
                protocol: client_version,
                role: Role::World,
                ..hello()
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        negotiated(&world, &ok);
        timeout(WAIT, async {
            let list = world.ticket(&ticket.ticket).await.unwrap();
            assert!(list.slots.iter().all(Option::is_none));
            let created = world
                .create_character(CreateCharacter {
                    slot: 0,
                    name: "Versioned".into(),
                    nation: 1,
                    race: 1,
                    class: 1,
                    appearance: vec![0, 0],
                    stats: Vec::new(),
                })
                .await
                .unwrap();
            assert_eq!(created.result, CreateCharacterReason::Ok);
            let start = world.select_character(created.summary.unwrap().id).await.unwrap();
            world.zone_ready(start.zone).await.unwrap();
            world.request_inventory().unwrap();
            while !matches!(
                world.recv_without_social_notices().await.unwrap(),
                ServerMessage::Inventory(_)
            ) {}
        })
        .await
        .expect("versioned session did not reach the world");

        let mut major = connect(server.login_addr().unwrap(), tls.clone()).await;
        let reject = timeout(
            WAIT,
            major.hello(Hello {
                protocol: ProtocolVersion {
                    major: current.major + 1,
                    minor: 0,
                },
                ..hello()
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
        assert_eq!(reject.reason, HelloRejectReason::Version);
        closed(&mut major, DisconnectReason::Version).await;

        server.shutdown().await.unwrap();
        // Every frame up to the shutdown decoded at the negotiated minor, or the bot would have
        // closed with a protocol error instead.
        closed(&mut world, DisconnectReason::Shutdown).await;
    }
}

#[tokio::test]
async fn t_ses_01_hello_and_login_rejection_reasons() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    config.login.maintenance = true;
    seed(&config, &["Player", "TimedBan", "PermanentBan"]);
    let server = Server::start(config).await.unwrap();
    let addr = server.login_addr().unwrap();
    for (request, reason, min, disconnect) in [
        (
            Hello {
                protocol: ProtocolVersion { major: 9, minor: 0 },
                ..hello()
            },
            HelloRejectReason::Version,
            Some("0.1.0"),
            DisconnectReason::Version,
        ),
        (
            Hello {
                realm: "another-realm".into(),
                ..hello()
            },
            HelloRejectReason::Realm,
            None,
            DisconnectReason::Other,
        ),
        (
            hello(),
            HelloRejectReason::Maintenance,
            None,
            DisconnectReason::Maintenance,
        ),
    ] {
        let mut client = connect(addr, tls.clone()).await;
        let reply = client.hello(request).await.unwrap().unwrap_err();
        assert_eq!(reply.reason, reason);
        assert_eq!(reply.min_client_build.as_deref(), min);
        closed(&mut client, disconnect).await;
    }

    server.set_login_maintenance(false);
    let mut client = begin(addr, tls.clone()).await;
    server.set_login_maintenance(true);
    assert_eq!(
        client
            .login("Player", PASSWORD)
            .await
            .unwrap()
            .unwrap_err()
            .reason,
        LoginFailReason::Maintenance
    );
    server.set_login_maintenance(false);

    let unknown = client.login("Missing", PASSWORD).await.unwrap().unwrap_err();
    let wrong = client.login("Player", BAD_PASSWORD).await.unwrap().unwrap_err();
    assert_eq!(unknown, wrong);
    assert_eq!(wrong.reason, LoginFailReason::BadCredentials);
    assert_eq!(wrong.until, None);
    assert_eq!(wrong.retry_after, None);

    let ban_until = SystemClock.now_unix_secs() + 3_600;
    for (name, until) in [("TimedBan", Some(ban_until)), ("PermanentBan", None)] {
        let account = server
            .storage()
            .get_account_by_name(name)
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        server.ban_account(account.id, until, None).await.unwrap();
        let fail = client.login(name, PASSWORD).await.unwrap().unwrap_err();
        assert_eq!(fail.reason, LoginFailReason::Banned);
        assert_eq!(fail.until, until.map(|time| u64::try_from(time).unwrap()));
    }

    for _ in 0..4 {
        assert_eq!(
            client
                .login("PLAYER", BAD_PASSWORD)
                .await
                .unwrap()
                .unwrap_err()
                .reason,
            LoginFailReason::BadCredentials
        );
    }
    let fail = client.login("Player", PASSWORD).await.unwrap().unwrap_err();
    assert_eq!(fail.reason, LoginFailReason::RateLimited);
    assert!(matches!(fail.retry_after, Some(899..=900)));

    server.shutdown().await.unwrap();
    closed(&mut client, DisconnectReason::Shutdown).await;
}

#[tokio::test]
async fn t_ses_01_duplicate_login_waits_for_old_session_and_world_lease() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player"]);

    let server = Server::start(config).await.unwrap();
    let addr = server.login_addr().unwrap();
    let mut first = begin(addr, tls.clone()).await;
    let login = first.login("Player", PASSWORD).await.unwrap().unwrap();
    let mut second = begin(addr, tls.clone()).await;
    let sessions = server.sessions().unwrap();
    let old_login = sessions.claim(AccountId(login.account_id)).await.unwrap_err();
    assert_eq!(
        second
            .login("Player", PASSWORD)
            .await
            .unwrap()
            .unwrap_err()
            .reason,
        LoginFailReason::AlreadyOnline
    );
    closed(&mut first, DisconnectReason::DuplicateLogin).await;

    timeout(WAIT, old_login.wait_finished()).await.unwrap();

    // Hold the same lease a world session will retain while saving a character.
    let mut world = sessions.claim(AccountId(login.account_id)).await.unwrap();
    world.activate();
    assert_eq!(
        second
            .login("Player", PASSWORD)
            .await
            .unwrap()
            .unwrap_err()
            .reason,
        LoginFailReason::AlreadyOnline
    );
    assert_eq!(
        timeout(WAIT, world.end_requested()).await.unwrap(),
        DisconnectReason::DuplicateLogin
    );

    assert_eq!(
        second
            .login("Player", PASSWORD)
            .await
            .unwrap()
            .unwrap_err()
            .reason,
        LoginFailReason::AlreadyOnline
    );
    let saving = sessions.claim(AccountId(login.account_id)).await.unwrap_err();
    assert!(timeout(Duration::ZERO, saving.wait_finished()).await.is_err());
    drop(world);
    timeout(WAIT, saving.wait_finished()).await.unwrap();
    assert_eq!(second.login("Player", PASSWORD).await.unwrap().unwrap(), login);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_acc_02_thousand_logins_from_one_address_do_not_starve_another() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture_with_toml(&release, LOGIN_FLOOD_LIMITS);
    // The generated TOML uses the minimum supported 19,456 KiB and one pass.
    seed(&config, &["Allowed", BASELINE_ACCOUNT]);
    let server = Server::start(config).await.unwrap();
    let addr = server.login_addr().unwrap();
    let solo = solo_login(addr, tls.clone()).await;
    let bad_ip = SocketAddr::from((Ipv4Addr::new(127, 0, 0, 2), 0));
    let good_ip = SocketAddr::from((Ipv4Addr::new(127, 0, 0, 3), 0));

    let mut attackers = Vec::new();
    for _ in 0..25 {
        let mut client = Bot::connect_from(addr, "login.synthetic.test", tls.clone(), bad_ip)
            .await
            .unwrap();
        client.hello(hello()).await.unwrap().unwrap();
        attackers.push(client);
    }
    let mut good = Bot::connect_from(addr, "login.synthetic.test", tls, good_ip)
        .await
        .unwrap();
    good.hello(hello()).await.unwrap().unwrap();

    let mut victims = JoinSet::new();
    let start = std::sync::Arc::new(tokio::sync::Barrier::new(attackers.len() + 1));
    for (connection, mut client) in attackers.into_iter().enumerate() {
        let start = start.clone();
        victims.spawn(async move {
            start.wait().await;
            let mut limited = 0;
            for attempt in 0..40 {
                // Every name is different, so the shared IP budget is the limiting rule.
                let name = format!("missing_{connection}_{attempt}");
                let fail = client.login(&name, BAD_PASSWORD).await.unwrap().unwrap_err();
                match fail.reason {
                    LoginFailReason::RateLimited => {
                        assert!(fail.retry_after.is_some());
                        limited += 1;
                    }
                    LoginFailReason::BadCredentials => {}
                    reason => panic!("unexpected login response {reason:?}"),
                }
            }
            limited
        });
    }

    start.wait().await;
    healthy_login_during_flood(&mut good, solo).await;
    let limited = timeout(WAIT, async {
        let mut limited = 0;
        while let Some(result) = victims.join_next().await {
            limited += result.unwrap();
        }
        limited
    })
    .await
    .unwrap();
    assert!((980..1000).contains(&limited), "rate-limited {limited} attempts");
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_acc_03_registration_quota_bans_and_cli_only_gm() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, path, mut config, tls) = fixture(&release);
    seed(&config, &["Operator", "TimedBan", "PermanentBan"]);
    let ban_until = SystemClock.now_unix_secs() + 3_600;
    let end = ban_until.to_string();
    for args in [
        &["account", "set-gm", "Operator", "3"][..],
        &["account", "ban", "TimedBan", "--until", &end][..],
        &["account", "ban", "PermanentBan"][..],
    ] {
        let output = cmd_with_clean_env()
            .args(args)
            .arg("--config")
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let server = Server::start(config.clone()).await.unwrap();
    let mut client = begin(server.login_addr().unwrap(), tls.clone()).await;
    assert_eq!(
        client.create_account("NewPlayer", PASSWORD).await.unwrap().result,
        CreateAccountReason::Disabled
    );
    let gm = client.login("Operator", PASSWORD).await.unwrap().unwrap();
    assert_eq!(gm.gm_level, 3);
    server
        .ban_account(AccountId(gm.account_id), None, None)
        .await
        .unwrap();
    closed(&mut client, DisconnectReason::Banned).await;
    server.shutdown().await.unwrap();

    config.login.open_registration = true;
    let server = Server::start(config).await.unwrap();
    let addr = server.login_addr().unwrap();
    let mut client = begin(addr, tls.clone()).await;
    for (name, password, reason) in [
        ("!", PASSWORD, CreateAccountReason::NameInvalid),
        ("NewPlayer", "short", CreateAccountReason::PasswordWeak),
        ("OPERATOR", PASSWORD, CreateAccountReason::NameTaken),
        ("NewPlayer", PASSWORD, CreateAccountReason::Ok),
        ("Second", PASSWORD, CreateAccountReason::Ok),
        ("Third", PASSWORD, CreateAccountReason::Ok),
        ("Fourth", PASSWORD, CreateAccountReason::RateLimited),
    ] {
        assert_eq!(
            client.create_account(name, password).await.unwrap().result,
            reason
        );
    }

    let remote_ip = SocketAddr::from((Ipv4Addr::new(127, 0, 0, 8), 0));
    let mut different = Bot::connect_from(addr, "login.synthetic.test", tls, remote_ip)
        .await
        .unwrap();
    different.hello(hello()).await.unwrap().unwrap();
    assert_eq!(
        different.create_account("Fourth", PASSWORD).await.unwrap().result,
        CreateAccountReason::Ok
    );
    for (name, until) in [
        ("TimedBan", Some(u64::try_from(ban_until).unwrap())),
        ("PermanentBan", None),
    ] {
        let fail = client.login(name, PASSWORD).await.unwrap().unwrap_err();
        assert_eq!(fail.reason, LoginFailReason::Banned);
        assert_eq!(fail.until, until);
    }

    assert_eq!(
        client
            .login("NewPlayer", PASSWORD)
            .await
            .unwrap()
            .unwrap()
            .gm_level,
        0
    );
    for message in [
        ClientMessage::Login(Login {
            account: "NewPlayer".into(),
            password: PASSWORD.into(),
        }),
        ClientMessage::CreateAccount(CreateAccount {
            account: "NewPlayer".into(),
            password: PASSWORD.into(),
        }),
    ] {
        let mut body = message.encode(0).unwrap();
        body.push(3);
        assert!(ClientMessage::decode(message.id(), &body, 0).is_err());
    }
    server.shutdown().await.unwrap();
}

fn listed(name: &str, major: u16, minor: u16) -> Extension {
    Extension {
        name: name.into(),
        version: ProtocolVersion { major, minor },
    }
}

/// Waits until the bot has received `count` extension frames and returns them as (id, body).
async fn extension_frames(client: &Bot, count: usize) -> Vec<(u16, Vec<u8>)> {
    let mut frames = Vec::new();
    timeout(WAIT, async {
        while frames.len() < count {
            frames.extend(
                client
                    .take_extensions()
                    .into_iter()
                    .map(|frame| (frame.id(), frame.into_body())),
            );
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    frames
}

/// VER-007: `HelloOk` lists the registered extensions the client also knows at the same major,
/// each at the lower minor, in the server's order; different majors, unknown names and
/// case-different names are dropped. A client's message of a negotiated extension reaches its
/// handler; the server refuses to send one outside `HelloOk`'s list or newer than its listed
/// minor; a client message outside the list, newer than its minor or before `HelloOk` closes the
/// connection with a protocol error.
#[tokio::test]
async fn ver_007_operator_extensions_negotiate_dispatch_and_gate_both_directions() {
    use cs_server::extensions::{ExtensionSendError, OperatorExtension};
    use std::sync::{Arc, Mutex};

    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    let refusals = Arc::new(Mutex::new(Vec::new()));
    let record = refusals.clone();
    let version = |major, minor| ProtocolVersion { major, minor };
    // `maps` 1.2 echoes 0x7000 reversed, then tries its 1.2 message and another extension's.
    let maps = OperatorExtension::new("maps", version(1, 2), move |peer, frame| {
        let mut body = frame.into_body();
        body.reverse();
        assert_eq!(peer.send(0x7000, body), Ok(()));
        let mut record = record.lock().unwrap();
        record.push(peer.send(0x7001, vec![1]));
        record.push(peer.send(0x7010, vec![2]));
        record.push(peer.send(0x7fff, vec![3]));
    })
    .message(0x7000, 0)
    .message(0x7001, 2);
    for extension in [
        maps,
        OperatorExtension::new("votes", version(2, 0), |_, _| panic!("votes is never negotiated"))
            .message(0x7010, 0),
        OperatorExtension::new("Ranks", version(1, 0), |_, _| {}),
        OperatorExtension::new("trade", version(1, 3), |_, _| {}),
    ] {
        config.extensions.register(extension).unwrap();
    }
    let server = Server::start(config).await.unwrap();
    let addr = server.login_addr().unwrap();
    let client_list = vec![
        listed("ghost", 1, 0),
        listed("trade", 1, 5),
        listed("maps", 1, 1),
        listed("votes", 1, 0),
        listed("ranks", 1, 0),
    ];

    let mut client = connect(addr, tls.clone()).await;
    let ok = timeout(
        WAIT,
        client.hello(Hello {
            extensions: client_list.clone(),
            ..hello()
        }),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    // Server order; the lower minor whichever side lists it.
    assert_eq!(ok.extensions, [listed("maps", 1, 1), listed("trade", 1, 3)]);

    client.send_extension(0x7000, vec![1, 2, 3]).unwrap();
    client.send_extension(0x7000, vec![9]).unwrap();
    // The refused sends would sit between the two echoes: the bot saw nothing else.
    assert_eq!(
        extension_frames(&client, 2).await,
        [(0x7000, vec![3, 2, 1]), (0x7000, vec![9])]
    );
    assert_eq!(
        *refusals.lock().unwrap(),
        [0x7001, 0x7010, 0x7fff, 0x7001, 0x7010, 0x7fff].map(|id| Err(ExtensionSendError::NotNegotiated(id)))
    );
    // A message of `maps` 1.2 after negotiating 1.1.
    client.send_extension(0x7001, vec![]).unwrap();
    closed(&mut client, DisconnectReason::ProtocolError).await;

    // A message of `votes`, dropped for its major; one no extension declares.
    for id in [0x7010, 0x7123] {
        let mut client = connect(addr, tls.clone()).await;
        let ok = timeout(
            WAIT,
            client.hello(Hello {
                extensions: client_list.clone(),
                ..hello()
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        assert_eq!(ok.extensions.len(), 2);
        client.send_extension(id, vec![]).unwrap();
        closed(&mut client, DisconnectReason::ProtocolError).await;
    }

    // Without any extension listed in Hello, even `maps`' 1.0 message is refused.
    let mut client = begin(addr, tls.clone()).await;
    client.send_extension(0x7000, vec![]).unwrap();
    closed(&mut client, DisconnectReason::ProtocolError).await;

    // Before HelloOk.
    let mut client = connect(addr, tls).await;
    client.send_extension(0x7000, vec![]).unwrap();
    closed(&mut client, DisconnectReason::ProtocolError).await;
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn ses_030_wrong_state_closes_with_protocol_error() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture(&release);
    let server = Server::start(config).await.unwrap();
    let mut client = connect(server.login_addr().unwrap(), tls).await;
    client
        .send(ClientMessage::Login(Login {
            account: "Player".into(),
            password: PASSWORD.into(),
        }))
        .unwrap();
    closed(&mut client, DisconnectReason::ProtocolError).await;
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn net_031_login_deadline_and_ticket_expiry() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    let one_second = Duration::from_secs(1);
    config.limits.login_timeout = one_second;
    config.login.ticket_lifetime = one_second;
    seed(&config, &["Player"]);

    crate::network_support::with_paused_time(async {
        let server = Server::start(config).await.unwrap();
        let addr = server.login_addr().unwrap();
        let mut client = begin(addr, tls.clone()).await;
        let mut waiting = begin(addr, tls).await;

        let millisecond = Duration::from_millis(1);
        tokio::time::advance(one_second - millisecond).await;
        client.login("Player", PASSWORD).await.unwrap().unwrap();
        // Cross the deadline and Tokio's timer-wheel rounding boundary.
        tokio::time::advance(2 * millisecond).await;
        closed(&mut waiting, DisconnectReason::Timeout).await;

        // The authenticated client can still use its session after the login deadline.
        let ticket = client.select_server(1).await.unwrap();
        assert_eq!(ticket.expires_in, 1);
        let tickets = server.tickets().unwrap();
        let wrong_ip = Ipv4Addr::new(127, 0, 0, 2).into();
        assert_eq!(
            tickets.consume(&ticket.ticket, wrong_ip),
            Err(TicketError::WrongIp)
        );
        tokio::time::advance(one_second).await;
        assert_eq!(
            tickets.consume(&ticket.ticket, addr.ip()),
            Err(TicketError::Expired)
        );
        server.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn t_acc_01_upgrade_hash_and_reset_account_failure_count() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    seed(&config, &["Player"]);
    config.login.password_hash.iterations += 1;
    config.worlds[0].port = config.login.port;
    let server = Server::start(config).await.unwrap();
    let addr = server.login_addr().unwrap();
    let mut client = begin(addr, tls.clone()).await;
    for _ in 0..4 {
        assert_eq!(
            client
                .login("Player", BAD_PASSWORD)
                .await
                .unwrap()
                .unwrap_err()
                .reason,
            LoginFailReason::BadCredentials
        );
    }
    client.login("Player", PASSWORD).await.unwrap().unwrap();
    let account = server
        .storage()
        .get_account_with_hash_by_name("Player")
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert!(!password::needs_rehash(&account.password_hash, &server.config().login.password_hash).unwrap());
    assert!(password::verify(PASSWORD, &account.password_hash).unwrap());

    // Retry through an unauthenticated peer while the first lease is still active.
    let mut different = begin(addr, tls).await;
    for _ in 0..5 {
        assert_eq!(
            different
                .login("Player", BAD_PASSWORD)
                .await
                .unwrap()
                .unwrap_err()
                .reason,
            LoginFailReason::BadCredentials
        );
    }
    assert_eq!(
        different
            .login("Player", PASSWORD)
            .await
            .unwrap()
            .unwrap_err()
            .reason,
        LoginFailReason::RateLimited
    );
    server.shutdown().await.unwrap();
}

#[cfg(feature = "dev-plaintext")]
#[tokio::test]
async fn dev_plaintext_is_explicit_and_loopback_only() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, _) = fixture(&release);
    config.tls.dev_plaintext = true;
    config.login.address = "0.0.0.0".into();
    assert!(Server::start(config.clone()).await.is_err());
    config.login.address = "127.0.0.1".into();
    seed(&config, &["Player"]);
    let server = Server::start(config).await.unwrap();
    let mut client = begin(server.login_addr().unwrap(), BotTls::dev_plaintext()).await;
    assert!(client.login("Player", PASSWORD).await.unwrap().is_ok());
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn acc_005a_auto_register_logs_in_unknown_names_on_loopback_only() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::acc_005a_auto_register_logs_in_unknown_names_on_loopback_only"
    )) {
        return;
    }
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    seed(&config, &["Player"]);
    config.login.auto_register = true;
    // Refused at start-up unless every listener is loopback, the world listener included.
    let mut public = config.clone();
    public.worlds[0].address = "0.0.0.0".into();
    assert!(Server::start(public).await.is_err());
    let mut public = config.clone();
    public.login.address = "0.0.0.0".into();
    assert!(Server::start(public).await.is_err());

    let audit = crate::network_support::Audit::default();
    let server = Server::start(config)
        .with_subscriber(audit.subscriber("cs_server::login"))
        .await
        .unwrap();
    let addr = server.login_addr().unwrap();
    // An unknown name logs in and creates the account with that password.
    let mut client = begin(addr, tls.clone()).await;
    assert!(client.login("Newcomer", PASSWORD).await.unwrap().is_ok());
    let created = server
        .storage()
        .get_account_by_name("Newcomer")
        .unwrap()
        .await
        .unwrap();
    assert!(created.is_some(), "the login created the account");
    // The new account keeps its password: the same name with another password fails.
    let mut client = begin(addr, tls.clone()).await;
    let failure = client
        .login("Newcomer", "a-different-password")
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(failure.reason, LoginFailReason::BadCredentials);
    // An existing account still needs its own password.
    let mut client = begin(addr, tls.clone()).await;
    let failure = client
        .login("Player", "not-the-password")
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(failure.reason, LoginFailReason::BadCredentials);
    // SES-004's rules still apply to the new name and password.
    let mut client = begin(addr, tls.clone()).await;
    let failure = client.login("Weakling", "x").await.unwrap().unwrap_err();
    assert_eq!(failure.reason, LoginFailReason::BadCredentials);
    // The reply stays bad credentials, but the log names the rule, never the password.
    audit
        .wait_for("auto-register refused: password not allowed: password length 1 bytes")
        .await;
    let mut client = begin(addr, tls.clone()).await;
    let failure = client.login("a!", PASSWORD).await.unwrap().unwrap_err();
    assert_eq!(failure.reason, LoginFailReason::BadCredentials);
    audit.wait_for("auto-register refused: name not allowed").await;
    assert!(!audit.contains(PASSWORD));
    assert!(
        server
            .storage()
            .get_account_by_name("Weakling")
            .unwrap()
            .await
            .unwrap()
            .is_none()
    );
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn acc_005a_auto_register_is_off_by_default() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture(&release);
    assert!(!config.login.auto_register);
    let server = Server::start(config).await.unwrap();
    let mut client = begin(server.login_addr().unwrap(), tls).await;
    let failure = client.login("Stranger", PASSWORD).await.unwrap().unwrap_err();
    assert_eq!(failure.reason, LoginFailReason::BadCredentials);
    assert!(
        server
            .storage()
            .get_account_by_name("Stranger")
            .unwrap()
            .await
            .unwrap()
            .is_none()
    );
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn admission_hook_receives_the_bound_source_ip_before_tls() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture(&release);
    let denied = Ipv4Addr::new(127, 0, 0, 9);
    let server = Server::start_with_admission(
        config,
        Some(std::sync::Arc::new(move |stage, peer| {
            assert!(matches!(
                stage,
                cs_net::AdmissionStage::TcpPeer { trusted_proxy: false }
            ));
            if peer.client.ip() == denied {
                Err(cs_net::AdmissionRejected)
            } else {
                Ok(None)
            }
        })),
    )
    .await
    .unwrap();

    let address = server.login_addr().unwrap();
    assert!(
        Bot::connect_from(address, "login.synthetic.test", tls.clone(), (denied, 0).into())
            .await
            .is_err()
    );
    let _allowed = begin(address, tls).await;
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_acc_02_taken_names_and_valid_login_flood_share_ip_hash_budget() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture_with_toml(&release, LOGIN_FLOOD_LIMITS);
    config.login.open_registration = true;
    let names: Vec<_> = (0..25).map(|index| format!("Valid{index}")).collect();
    let accounts: Vec<_> = names
        .iter()
        .map(String::as_str)
        .chain(["Taken", "Allowed", BASELINE_ACCOUNT])
        .collect();
    seed(&config, &accounts);
    let server = Server::start(config).await.unwrap();
    let addr = server.login_addr().unwrap();
    let solo = solo_login(addr, tls.clone()).await;
    let attacker_ip = SocketAddr::from((Ipv4Addr::new(127, 0, 0, 2), 0));
    let good_ip = SocketAddr::from((Ipv4Addr::new(127, 0, 0, 3), 0));
    let sessions = server.sessions().unwrap();
    let mut existing = Vec::new();
    for name in &names {
        let account = server
            .storage()
            .get_account_by_name(name.as_str())
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        let valid = sessions.claim(account.id).await.unwrap();
        valid.activate();
        existing.push(valid);
    }

    let mut attackers = Vec::new();
    for _ in 0..25 {
        let mut client = Bot::connect_from(addr, "login.synthetic.test", tls.clone(), attacker_ip)
            .await
            .unwrap();
        client.hello(hello()).await.unwrap().unwrap();
        attackers.push(client);
    }
    let mut good = Bot::connect_from(addr, "login.synthetic.test", tls.clone(), good_ip)
        .await
        .unwrap();
    good.hello(hello()).await.unwrap().unwrap();

    let mut flood = JoinSet::new();
    let start = std::sync::Arc::new(tokio::sync::Barrier::new(attackers.len() + 1));
    for (mut client, name) in attackers.into_iter().zip(names) {
        let start = start.clone();
        flood.spawn(async move {
            start.wait().await;
            let mut duplicate = 0;
            for _ in 0..20 {
                assert_eq!(
                    client.create_account("tAkEn", PASSWORD).await.unwrap().result,
                    CreateAccountReason::NameTaken
                );
                let fail = client.login(&name, PASSWORD).await.unwrap().unwrap_err();
                match fail.reason {
                    LoginFailReason::AlreadyOnline => duplicate += 1,
                    LoginFailReason::RateLimited => assert!(fail.retry_after.is_some()),
                    reason => panic!("unexpected valid login response {reason:?}"),
                }
            }
            duplicate
        });
    }

    start.wait().await;
    healthy_login_during_flood(&mut good, solo).await;
    let duplicate = timeout(WAIT, async {
        let mut duplicate = 0;
        while let Some(result) = flood.join_next().await {
            duplicate += result.unwrap();
        }
        duplicate
    })
    .await
    .unwrap();
    assert!((1..500).contains(&duplicate));

    // The taken-name flood never reached hashing. All three attempts remain available.
    let mut registration = Bot::connect_from(addr, "login.synthetic.test", tls, attacker_ip)
        .await
        .unwrap();
    registration.hello(hello()).await.unwrap().unwrap();
    for name in ["NewOne", "NewTwo", "NewThree"] {
        assert_eq!(
            registration.create_account(name, PASSWORD).await.unwrap().result,
            CreateAccountReason::Ok
        );
    }
    assert_eq!(
        registration
            .create_account("NewFour", PASSWORD)
            .await
            .unwrap()
            .result,
        CreateAccountReason::RateLimited
    );
    drop(existing);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn ses_006_handoff_reserves_account_until_redemption_or_expiry() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    config.login.ticket_lifetime = Duration::from_secs(15);
    seed(&config, &["Player"]);
    let server = Server::start(config).await.unwrap();
    let addr = server.login_addr().unwrap();
    let sessions = server.sessions().unwrap();
    let store = server.tickets().unwrap();

    let mut first = begin(addr, tls.clone()).await;
    let id = AccountId(first.login("Player", PASSWORD).await.unwrap().unwrap().account_id);
    let old = sessions.claim(id).await.unwrap_err();
    let ticket = first.select_server(1).await.unwrap();
    timeout(WAIT, old.wait_finished()).await.unwrap();

    let mut second = begin(addr, tls.clone()).await;
    let reply = second.login("Player", PASSWORD).await.unwrap().unwrap_err();
    assert_eq!(reply.reason, LoginFailReason::AlreadyOnline);
    assert_eq!(
        store.consume(&ticket.ticket, "127.0.0.2".parse().unwrap()),
        Err(TicketError::WrongIp)
    );
    assert!(sessions.claim(id).await.is_err());
    assert_eq!(store.consume(&ticket.ticket, addr.ip()), Ok(id));

    let world = sessions.claim(id).await.unwrap();
    world.activate();
    assert_eq!(
        second
            .login("Player", PASSWORD)
            .await
            .unwrap()
            .unwrap_err()
            .reason,
        LoginFailReason::AlreadyOnline
    );
    drop(world);
    second.login("Player", PASSWORD).await.unwrap().unwrap();
    let ticket = second.select_server(1).await.unwrap();

    sleep(Duration::from_secs(ticket.expires_in.into())).await;
    let mut third = begin(addr, tls).await;
    // The expired handoff releases the account even before a ticket-store lookup.
    assert!(third.login("Player", PASSWORD).await.unwrap().is_ok());
    assert_eq!(
        store.consume(&ticket.ticket, addr.ip()),
        Err(TicketError::Expired)
    );
    assert!(sessions.claim(id).await.is_err());
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn ses_006_ticket_capacity_refuses_new_tickets_and_reuses_retired_space() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    config.login.ticket_capacity = 1;
    seed(&config, &["First", "Second", "Third"]);
    let server = Server::start(config).await.unwrap();
    let addr = server.login_addr().unwrap();
    let store = server.tickets().unwrap();

    let mut first = begin(addr, tls.clone()).await;
    let first_id = AccountId(first.login("First", PASSWORD).await.unwrap().unwrap().account_id);
    let ticket = first.select_server(1).await.unwrap();

    let mut second = begin(addr, tls.clone()).await;
    second.login("Second", PASSWORD).await.unwrap().unwrap();
    second
        .send(ClientMessage::SelectServer(SelectServer { world: 1 }))
        .unwrap();
    closed(&mut second, DisconnectReason::Other).await;
    assert_eq!(store.consume(&ticket.ticket, addr.ip()), Ok(first_id));
    assert_eq!(store.consume(&ticket.ticket, addr.ip()), Err(TicketError::Used));

    let mut third = begin(addr, tls).await;
    let third_id = AccountId(third.login("Third", PASSWORD).await.unwrap().unwrap().account_id);
    let newer = third.select_server(1).await.unwrap();
    assert_eq!(store.consume(&ticket.ticket, addr.ip()), Err(TicketError::Forged));
    assert_eq!(store.consume(&newer.ticket, addr.ip()), Ok(third_id));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn acc_006_live_ban_broadcast_disconnects_only_the_target() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Target", "Other"]);
    let server = Server::start(config).await.unwrap();
    let addr = server.login_addr().unwrap();
    let mut target = begin(addr, tls.clone()).await;
    let mut other = begin(addr, tls.clone()).await;
    other.login("Other", PASSWORD).await.unwrap().unwrap();

    let banned = AccountId(
        target
            .login("Target", PASSWORD)
            .await
            .unwrap()
            .unwrap()
            .account_id,
    );
    let until = SystemClock.now_unix_secs() + 3_600;
    server.ban_account(banned, Some(until), None).await.unwrap();
    closed(&mut target, DisconnectReason::Banned).await;
    assert!(other.server_list().await.is_ok());
    let mut retry = begin(addr, tls).await;
    let fail = retry.login("Target", PASSWORD).await.unwrap().unwrap_err();
    assert_eq!(fail.reason, LoginFailReason::Banned);
    assert_eq!(fail.until, Some(u64::try_from(until).unwrap()));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn ses_030_repeat_login_after_authentication_is_a_protocol_error() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player"]);
    let server = Server::start(config).await.unwrap();
    let mut client = begin(server.login_addr().unwrap(), tls).await;
    client.login("Player", PASSWORD).await.unwrap().unwrap();
    client
        .send(ClientMessage::Login(Login {
            account: "Other".into(),
            password: BAD_PASSWORD.into(),
        }))
        .unwrap();
    closed(&mut client, DisconnectReason::ProtocolError).await;
    server.shutdown().await.unwrap();
}
