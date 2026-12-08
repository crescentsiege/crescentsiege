//! Spec 45 acceptance with real TLS listeners and source-bound loopback bots.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod fixture {
    //! Synthetic release and accounts for the loopback limits tests.

    use std::collections::BTreeMap;
    use std::ffi::OsStr;
    use std::fs;
    use std::num::NonZeroU64;
    use std::path::Path;

    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use cs_bot::BotTls;
    use cs_formats::table::NoResolver;
    use cs_formats::table::source::{SourceFormat, SourceOptions, compile_format};
    use cs_formats::{admitted, terrain, zone};
    use cs_pack_core::{
        AssetKind, BlobStore, Channel, ClientVersions, Limits, PackageAsset, PackageBuilder, ReleaseIdentity,
        ReleaseManifest, ReleasePackage, Role,
    };
    use cs_profile::engine::{engine_tables, profile_schema};
    use cs_profile::{PROFILE_API, Profile, compiled_table_id};
    use cs_server::config::ServerConfig;
    use cs_storage::{CharacterState, NewCharacter, SqliteStorage, Storage, password};
    use rcgen::PublicKeyData;
    use semver::Version;
    use tempfile::TempDir;
    use time::OffsetDateTime;

    pub const HOST: &str = "limits.synthetic.test";
    pub const REALM: &str = "limits-test";
    pub const PASSWORD: &str = "synthetic account password";

    pub fn fixture(settings: &[&str], extra_toml: &str) -> (TempDir, ServerConfig, BotTls) {
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        write_release(root);
        let identity = rcgen::generate_simple_self_signed(vec![HOST.into()]).unwrap();
        fs::write(root.join("server.crt"), identity.cert.pem()).unwrap();
        fs::write(root.join("server.key"), identity.signing_key.serialize_pem()).unwrap();
        let public_key = identity.signing_key.subject_public_key_info();
        let hash = ring::digest::digest(&ring::digest::SHA256, &public_key);
        let pin = STANDARD.encode(hash.as_ref());
        let config_path = root.join("server.toml");
        fs::write(
            &config_path,
            format!(
                "[login]\nport = 0\nargon2_iterations = 1\n\
             [world]\nport = 0\n\
             [tls]\ncert = 'server.crt'\nkey_file = 'server.key'\n\
             [storage]\npath = 'limits.sqlite'\n\
             [content]\npath = '.'\nrealm = '{REALM}'\n{extra_toml}"
            ),
        )
        .unwrap();
        let overrides: Vec<_> = settings.iter().map(OsStr::new).collect();
        let config = ServerConfig::load_with_env(Some(&config_path), &BTreeMap::new(), &overrides).unwrap();
        (temp, config, BotTls::pinned(&[&pin]).unwrap())
    }

    pub fn seed(config: &ServerConfig, accounts: &[&str]) {
        let db = SqliteStorage::open_default(&config.storage.path).unwrap();
        let hash = password::hash(PASSWORD, &config.login.password_hash).unwrap();
        for name in accounts {
            let account = db.create_account(name, &hash).unwrap();
            db.create_character(&NewCharacter {
                account_id: account.id,
                world: 1,
                slot: 0,
                name: format!("{name}Hero"),
                nation: 1,
                race: 1,
                class: 1,
                appearance: vec![],
                // Alive: a character saved at hp 0 enters dead and is sent `Death` (WLD-096, Q-1474).
                state: CharacterState {
                    hp: 100,
                    mp: 50,
                    ..CharacterState::default()
                },
            })
            .unwrap();
        }
    }

    fn write_release(root: &Path) {
        let (zone, floor) = flat_map();
        let limits = Limits::default();
        let store = BlobStore::new(root, limits);
        let mut package = PackageBuilder::new(&store, "test.limits".parse().unwrap(), Version::new(1, 0, 0));
        package.set_profile_api(Some(PROFILE_API.major));
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let zones = compile_format(
            profile.tables().schema("zones").unwrap(),
            "zones.toml",
            include_bytes!("../../cs-testdata/fixtures/world/zones.toml"),
            SourceFormat::Toml,
            &NoResolver,
            &SourceOptions::default(),
        )
        .unwrap();
        add(
            &mut package,
            &compiled_table_id("zones"),
            AssetKind::Table,
            Role::Both,
            &zones.bytes,
        );
        for (path, bytes) in [
            (
                "zones/synthetic.cszsrv",
                include_bytes!("../../cs-testdata/fixtures/world/synthetic.cszsrv").as_slice(),
            ),
            (
                "zones/synthetic-second.cszsrv",
                include_bytes!("../../cs-testdata/fixtures/world/synthetic-second.cszsrv").as_slice(),
            ),
        ] {
            add(&mut package, path, AssetKind::Zone, Role::Server, bytes);
        }
        add(
            &mut package,
            "zones/synthetic.cszone",
            AssetKind::Zone,
            Role::Both,
            &zone,
        );
        add(
            &mut package,
            "terrain/synthetic.csterrain",
            AssetKind::Terrain,
            Role::Both,
            &floor,
        );
        let (manifest, manifest_hash) = package.build().unwrap();
        let release = ReleaseManifest::new(
            ReleaseIdentity {
                realm: REALM.parse().unwrap(),
                channel: Channel::default(),
                release: NonZeroU64::MIN,
            },
            OffsetDateTime::UNIX_EPOCH,
            vec![ReleasePackage {
                name: manifest.name().clone(),
                version: manifest.version().clone(),
                manifest_hash,
            }],
            ClientVersions {
                minimum: Version::new(0, 1, 0),
                recommended: Version::new(0, 1, 0),
            },
        )
        .unwrap();
        let channels = root.join("channels");
        fs::create_dir(&channels).unwrap();
        fs::write(
            channels.join("live.release"),
            release.encode_zstd(&limits).unwrap(),
        )
        .unwrap();
    }

    fn add<'a>(package: &mut PackageBuilder<'a>, path: &str, kind: AssetKind, role: Role, bytes: &'a [u8]) {
        package
            .add_asset(PackageAsset {
                id: path.parse().unwrap(),
                kind,
                format: admitted::current(kind.as_str()).unwrap(),
                role,
                bytes,
                already_compressed: false,
            })
            .unwrap();
    }

    fn flat_map() -> (Vec<u8>, Vec<u8>) {
        let cell_types = vec![zone::CellType::Normal];
        let lists = zone::GridLists::from_lists(&cell_types, 1, [Vec::<u32>::new()]).unwrap();
        let zone = zone::Zone {
            header: zone::Header {
                grid_origin: [0.0, 0.0],
                sub_cell_size: 4.0,
                sub_cells_per_cell: 1,
                cells_x: 1,
                cells_z: 1,
                map_min: [0.0, 0.0],
                map_max: [128.0, 128.0],
                ray_top: 256.0,
                terrain: "terrain/synthetic.csterrain".into(),
            },
            grid: zone::Grid { cell_types, lists },
            shapes: vec![],
            objects: vec![],
            object_effects: vec![],
            faces: vec![],
            arrival: None,
            areas: vec![],
            sound_sets: vec![],
            sound_areas: vec![],
            lights: vec![],
            flags: vec![],
            birds: vec![],
        };
        let floor = terrain::Terrain {
            header: terrain::Header {
                samples_per_side: 33,
                cell_size: 4.0,
                origin: [-32.0, 0.0],
                layer_blend: terrain::LayerBlend::Add,
                colour_map_double_inset: false,
            },
            heights: vec![0.0; 33 * 33],
            normals: None,
            cells: vec![
                terrain::Cell {
                    tiles: [terrain::NO_TILE; 2],
                    orientations: [0; 2],
                    colour_map_cell: false,
                };
                32 * 32
            ],
            tiles: None,
            colour_map: None,
            light_map: None,
            water: None,
        };
        (zone.to_bytes().unwrap(), terrain::write(&floor).unwrap())
    }
}

use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use cs_bot::{Bot, BotError, BotTls, LeaveAnswer};
use cs_platform::log::{LogGuard, LogSettings};
use cs_proto::{
    ChatChannel, ChatSend, ClientMessage, DisconnectReason, EnterWorld, Extension, GmCommand, Hello,
    MoveInput, MoveMode, PROTOCOL_VERSION, Platform, Posture, Role,
};
use cs_server::{config::ServerConfig, server::Server};
use tokio::net::TcpSocket;
use tokio::sync::Notify;
use tokio::time::{sleep, timeout};

use fixture::{HOST, PASSWORD, REALM, fixture, seed};

#[path = "support/waits.rs"]
mod waits;
use waits::{QUIET, WAIT};

fn source(octet: u8) -> SocketAddr {
    (Ipv4Addr::new(127, 0, 0, octet), 0).into()
}

async fn connect(addr: SocketAddr, tls: &BotTls, from: u8) -> Result<Bot, BotError> {
    timeout(WAIT, Bot::connect_from(addr, HOST, tls.clone(), source(from)))
        .await
        .expect("server did not finish or refuse the TLS handshake")
}

async fn refused(addr: SocketAddr, tls: &BotTls, from: u8) {
    assert!(
        matches!(
            connect(addr, tls, from).await,
            Err(BotError::Connect(cs_net::ConnectError::Tls(_)))
        ),
        "expected the listener to close before TLS from {} to {addr}",
        source(from).ip(),
    );
}

async fn begin(addr: SocketAddr, tls: &BotTls, from: u8, role: Role) -> Bot {
    begin_with(addr, tls, from, role, &[]).await
}

async fn begin_with(addr: SocketAddr, tls: &BotTls, from: u8, role: Role, extensions: &[Extension]) -> Bot {
    let mut bot = connect(addr, tls, from).await.unwrap();
    let ok = bot
        .hello(Hello {
            protocol: PROTOCOL_VERSION,
            client_build: "0.1.0".into(),
            platform: Platform::Linux,
            realm: REALM.into(),
            role,
            extensions: extensions.to_vec(),
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ok.extensions, extensions);
    bot
}

async fn select_character(server: &Server, tls: &BotTls, from: u8, account: &str) -> (Bot, EnterWorld) {
    select_character_with(server, tls, from, account, &[]).await
}

async fn select_character_with(
    server: &Server,
    tls: &BotTls,
    from: u8,
    account: &str,
    extensions: &[Extension],
) -> (Bot, EnterWorld) {
    let mut login = begin(server.login_addr().unwrap(), tls, from, Role::Login).await;
    login.login(account, PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(1).await.unwrap();
    let world = server.world_addr(1).unwrap();
    assert_eq!(ticket.port, world.port());
    let mut bot = begin_with(world, tls, from, Role::World, extensions).await;
    let list = bot.ticket(&ticket.ticket).await.unwrap();
    let character = list.slots.into_iter().flatten().next().unwrap();
    let enter = bot.select_character(character.id).await.unwrap();
    (bot, enter)
}

async fn close(mut bot: Bot) {
    bot.close(DisconnectReason::Other);
    assert!(timeout(WAIT, bot.recv()).await.unwrap().is_err());
}

#[tokio::test]
async fn t_lim_01_admission_caps_span_login_and_world() {
    let (_temp, mut config, tls) = fixture(
        &[
            "limits.max_connections_per_ip=2",
            "limits.new_connections_per_ip_per_minute=4",
            "limits.max_connections=4",
            "limits.auto_block_violations=100",
        ],
        "",
    );
    // World 1 shares the login listener. World 2 binds a separate loopback listener.
    let mut dedicated = config.worlds.first().unwrap().clone();
    dedicated.id = 2;
    dedicated.address = "127.0.0.2".into();
    config.worlds.push(dedicated);
    seed(&config, &["Player"]);
    let server = Server::start(config).await.unwrap();
    let login = server.login_addr().unwrap();
    let world = server.world_addr(2).unwrap();
    assert_eq!(server.world_addr(1), Some(login));
    assert_ne!(login, world);

    let login_slot = begin(login, &tls, 11, Role::Login).await;
    let world_slot = begin(world, &tls, 11, Role::World).await;
    for addr in [world, login, world, login] {
        refused(addr, &tls, 11).await;
    }
    close(world_slot).await;
    close(login_slot).await;
    close(begin(world, &tls, 11, Role::World).await).await;
    close(begin(login, &tls, 11, Role::Login).await).await;
    refused(world, &tls, 11).await;
    refused(login, &tls, 11).await;

    let first = begin(world, &tls, 12, Role::World).await;
    let second = begin(login, &tls, 13, Role::Login).await;
    let third = begin(world, &tls, 14, Role::World).await;
    let fourth = begin(login, &tls, 15, Role::Login).await;
    for (addr, from) in [(login, 16), (world, 17), (login, 18), (world, 19)] {
        refused(addr, &tls, from).await;
    }
    close(fourth).await;
    close(third).await;

    // Rejected sources cannot prevent a different address from using the available capacity.
    timeout(WAIT, async {
        let (mut bot, enter) = select_character(&server, &tls, 20, "Player").await;
        assert_eq!(bot.zone_ready(enter.zone).await.unwrap().entered.zone, enter.zone);
    })
    .await
    .unwrap();

    close(second).await;
    close(first).await;
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_lim_01_handshake_budget_spans_login_and_world() {
    let (_temp, config, tls) = fixture(&["limits.max_tls_handshakes=1", "world.address=127.0.0.2"], "");
    let occupying = source(21);
    let accepted = Arc::new(Notify::new());
    let notify = accepted.clone();
    let server = Server::start_with_admission(
        config,
        Some(Arc::new(move |_, peer| {
            if peer.client.ip() == occupying.ip() {
                notify.notify_one();
            }
            Ok(None)
        })),
    )
    .await
    .unwrap();
    let login = server.login_addr().unwrap();
    let world = server.world_addr(1).unwrap();
    assert_ne!(login, world);
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind(occupying).unwrap();
    let stalled = socket.connect(login).await.unwrap();
    // The admission callback runs after the accept loop takes the handshake permit.
    timeout(WAIT, accepted.notified()).await.unwrap();
    refused(login, &tls, 22).await;
    refused(world, &tls, 22).await;
    drop(stalled);

    timeout(WAIT, async {
        loop {
            match connect(world, &tls, 22).await {
                Ok(bot) => break close(bot).await,
                Err(BotError::Connect(cs_net::ConnectError::Tls(_))) => {
                    sleep(Duration::from_millis(10)).await;
                }
                Err(error) => panic!("unexpected connect error {error}"),
            }
        }
    })
    .await
    .unwrap();
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_lim_02_each_m5_class_drops_before_state_check_and_disconnects_at_threshold() {
    let (_temp, config, tls) = fixture(
        &[
            "limits.rate_movement_per_sec=1",
            "limits.rate_movement_burst=2",
            "limits.chat_rate=1",
            "limits.chat_burst=2",
            "limits.rate_gm_per_sec=1",
            "limits.rate_gm_burst=2",
            "limits.rate_other_per_sec=1",
            "limits.rate_other_burst=6",
        ],
        "",
    );
    let cases = [
        (
            31,
            "Mover",
            ClientMessage::MoveInput(MoveInput {
                seq: 1,
                tick: 0,
                position: [0.0; 3],
                heading: 0.0,
                mode: MoveMode::Stop,
                speed: None,
            }),
        ),
        (
            32,
            "Talker",
            ClientMessage::ChatSend(ChatSend {
                channel: ChatChannel::Say,
                to: None,
                text: "synthetic chat".into(),
            }),
        ),
        (
            33,
            "Operator",
            ClientMessage::GmCommand(GmCommand { line: "test".into() }),
        ),
        (34, "Other", ClientMessage::Posture(Posture { sitting: true })),
    ];
    seed(&config, &cases.each_ref().map(|(_, account, _)| *account));
    let limits = config.limits.clone();
    let server = Server::start(config).await.unwrap();

    for (from, account, message) in cases {
        let (mut bot, enter) = timeout(WAIT, select_character(&server, &tls, from, account))
            .await
            .unwrap();
        bot.zone_ready(enter.zone).await.unwrap();
        assert!(matches!(
            bot.return_to_character_select().await.unwrap(),
            LeaveAnswer::CharacterList(_)
        ));
        let info = cs_proto::client_message_info(message.id()).unwrap();
        let rate = limits.rate(info.class);
        let already_sent = if info.class == cs_proto::MessageClass::Other {
            // Hello, Ticket, SelectCharacter, ZoneReady, and ReturnToCharacterSelect
            // spent five tokens. Refill the bucket while those frames remain in the window.
            sleep(Duration::from_secs(5)).await;
            5
        } else {
            0
        };
        // After leaving the world, SES-030 discards these InWorld frames. Its
        // counter witnesses which frames passed the rate stage.
        let before = server.stale_world_requests();
        let start = Instant::now();
        for _ in already_sent..rate.flood_limit() {
            bot.send(message.clone()).unwrap();
        }
        let result = timeout(QUIET, bot.recv()).await;
        assert!(
            result.is_err(),
            "{} produced {result:?} at or below its strict flood threshold",
            info.name
        );
        bot.send(message).unwrap();
        assert!(
            matches!(
                timeout(WAIT, bot.recv()).await.unwrap(),
                Err(BotError::Disconnected(DisconnectReason::ProtocolError))
            ),
            "{} must disconnect one message over the threshold",
            info.name,
        );
        assert!(start.elapsed() < cs_net::limits::FLOOD_WINDOW);
        assert_eq!(
            server.stale_world_requests() - before,
            u64::from(rate.burst),
            "{}",
            info.name
        );
    }
    server.shutdown().await.unwrap();
}

/// Q-1528: LIM-011 counts operator-extension messages (VER-007) as everything else. A burst of
/// a negotiated extension message, alone or interleaved with a schema everything-else message,
/// spends that one bucket: exactly `burst` messages pass, the rest are dropped before the
/// handler, and one past the flood threshold disconnects with a protocol error, as
/// `t_lim_02_each_m5_class_drops_before_state_check_and_disconnects_at_threshold` shows for
/// `Posture` alone.
#[tokio::test]
async fn t_lim_02_extension_messages_spend_the_everything_else_bucket() {
    use cs_proto::{MessageClass, ProtocolVersion};
    use cs_server::extensions::OperatorExtension;
    use std::sync::atomic::{AtomicU64, Ordering};

    const PROBE: u16 = 0x7000;
    let (_temp, mut config, tls) = fixture(&["limits.rate_other_per_sec=1", "limits.rate_other_burst=6"], "");
    let version = ProtocolVersion { major: 1, minor: 0 };
    let handled = Arc::new(AtomicU64::new(0));
    let count = handled.clone();
    config
        .extensions
        .register(
            OperatorExtension::new("probe", version, move |_, frame| {
                assert_eq!(frame.id(), PROBE);
                count.fetch_add(1, Ordering::Relaxed);
            })
            .message(PROBE, 0),
        )
        .unwrap();
    let listed = [Extension {
        name: "probe".into(),
        version,
    }];
    let cases = [(35, "Extender", false), (36, "Mixer", true)];
    seed(&config, &cases.each_ref().map(|(_, account, _)| *account));
    let rate = config.limits.rate(MessageClass::Other);
    let posture = ClientMessage::Posture(Posture { sitting: true });
    assert_eq!(
        cs_proto::client_message_info(posture.id()).unwrap().class,
        MessageClass::Other
    );
    let server = Server::start(config).await.unwrap();

    for (from, account, mixed) in cases {
        let (mut bot, enter) = timeout(WAIT, select_character_with(&server, &tls, from, account, &listed))
            .await
            .unwrap();
        bot.zone_ready(enter.zone).await.unwrap();
        assert!(matches!(
            bot.return_to_character_select().await.unwrap(),
            LeaveAnswer::CharacterList(_)
        ));
        // As in the Posture case: five everything-else frames are in the window, and the
        // bucket refills meanwhile.
        sleep(Duration::from_secs(5)).await;
        let (handled_before, stale_before) = (handled.load(Ordering::Relaxed), server.stale_world_requests());
        let start = Instant::now();
        for index in 5..rate.flood_limit() {
            if mixed && index.is_multiple_of(2) {
                bot.send(posture.clone()).unwrap();
            } else {
                bot.send_extension(PROBE, vec![1]).unwrap();
            }
        }
        let result = timeout(QUIET, bot.recv()).await;
        assert!(
            result.is_err(),
            "{account} produced {result:?} at or below the strict flood threshold"
        );
        bot.send_extension(PROBE, vec![1]).unwrap();
        assert!(
            matches!(
                timeout(WAIT, bot.recv()).await.unwrap(),
                Err(BotError::Disconnected(DisconnectReason::ProtocolError))
            ),
            "{account} must disconnect one message over the threshold"
        );
        assert!(start.elapsed() < cs_net::limits::FLOOD_WINDOW);
        let handled = handled.load(Ordering::Relaxed) - handled_before;
        let stale = server.stale_world_requests() - stale_before;
        assert_eq!(handled + stale, u64::from(rate.burst), "{account}");
        if mixed {
            assert!(handled > 0 && stale > 0, "{account}: {handled} + {stale}");
        } else {
            assert_eq!(stale, 0, "{account}");
        }
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_css_19_social_ranges_share_bucket_and_disconnect_at_limit() {
    use cs_proto::{ClanMembersRequest, FriendListRequest, MessageClass, NameChange, QuestRequest};
    let (_temp, config, tls) = fixture(&[], "");
    let rate = config.limits.rate(MessageClass::Social);
    assert_eq!((rate.per_sec, rate.burst), (5, 10));
    seed(&config, &["Social"]);
    let server = Server::start(config).await.unwrap();
    let (mut bot, enter) = timeout(WAIT, select_character(&server, &tls, 52, "Social"))
        .await
        .unwrap();
    bot.zone_ready(enter.zone).await.unwrap();
    assert!(matches!(
        bot.return_to_character_select().await.unwrap(),
        LeaveAnswer::CharacterList(_)
    ));

    for id in 0x0a00..=0x0cff {
        if let Some(info) = cs_proto::client_message_info(id) {
            assert_eq!(
                info.class,
                if info.name == "RoomSay" {
                    MessageClass::Chat
                } else {
                    MessageClass::Social
                },
                "{}",
                info.name
            );
        }
    }
    let requests = [
        ClientMessage::QuestRequest(QuestRequest {
            seq: 1,
            action: cs_proto::QuestAction::Check,
            quest: 1,
            npc: None,
            pick: None,
        }),
        ClientMessage::ClanMembersRequest(ClanMembersRequest {}),
        ClientMessage::FriendListRequest(FriendListRequest {}),
        ClientMessage::NameChange(NameChange {
            ticket: 1,
            name: "Probe".into(),
        }),
    ];
    let before = server.stale_world_requests();
    timeout(WAIT, async {
        for message in requests.iter().cycle().take(rate.flood_limit() as usize) {
            loop {
                match bot.send(message.clone()) {
                    Ok(()) => break,
                    Err(BotError::QueueFull) => tokio::task::yield_now().await,
                    Err(error) => panic!("failed to send a social request: {error}"),
                }
            }
        }
    })
    .await
    .unwrap();
    assert!(timeout(QUIET, bot.recv()).await.is_err());
    assert_eq!(server.stale_world_requests() - before, u64::from(rate.burst));
    bot.send(requests[3].clone()).unwrap();
    assert!(matches!(
        timeout(WAIT, bot.recv()).await.unwrap(),
        Err(BotError::Disconnected(DisconnectReason::ProtocolError))
    ));
    server.shutdown().await.unwrap();
}

/// A decodable instance of client message `id`: the shortest all-zero body the codec accepts (empty strings,
/// absent options, empty lists, the first enum value, zero numbers), or failing that the shortest with one byte
/// set to 1 (one present option, for messages whose check needs exactly one).
fn zero_message(id: u16) -> Option<ClientMessage> {
    (0..=64).find_map(|len| {
        let zero = vec![0; len];
        ClientMessage::decode(id, &zero, 0).ok().or_else(|| {
            (0..len).find_map(|at| {
                let mut body = zero.clone();
                body[at] = 1;
                ClientMessage::decode(id, &body, 0).ok()
            })
        })
    })
}

/// Samples for the routes whose decode checks need non-empty text, lists or matching sizes.
fn checked_sample(name: &str) -> Option<ClientMessage> {
    use cs_proto as p;
    let text = || "Probe".to_owned();
    Some(match name {
        "FriendAdd" => ClientMessage::FriendAdd(p::FriendAdd { name: text() }),
        "FriendRemove" => ClientMessage::FriendRemove(p::FriendRemove { name: text() }),
        "BlockAdd" => ClientMessage::BlockAdd(p::BlockAdd { name: text() }),
        "BlockRemove" => ClientMessage::BlockRemove(p::BlockRemove { name: text() }),
        "MailSend" => ClientMessage::MailSend(p::MailSend {
            to: text(),
            subject: text(),
            text: text(),
            money: 0,
            item: None,
            postage: 0,
        }),
        "MailDelete" => ClientMessage::MailDelete(p::MailDelete { ids: vec![1] }),
        "RoomCreate" => ClientMessage::RoomCreate(p::RoomCreate {
            name: text(),
            limit: 2,
            password: String::new(),
        }),
        "RoomSay" => ClientMessage::RoomSay(p::RoomSay { text: text() }),
        "NameChange" => ClientMessage::NameChange(p::NameChange {
            ticket: 1,
            name: text(),
        }),
        "BoardRegister" => ClientMessage::BoardRegister(p::BoardRegister {
            kind: p::BoardKind::Party,
            wanted: 1,
            message: text(),
        }),
        "SymbolRequest" => ClientMessage::SymbolRequest(p::SymbolRequest { clans: vec![1] }),
        // The pixel check needs width × height × 4 bytes (CSS-085).
        "SymbolUpload" => ClientMessage::SymbolUpload(p::SymbolUpload {
            width: 8,
            height: 8,
            pixels: vec![0; 8 * 8 * 4],
        }),
        _ => return None,
    })
}

/// CSS-176 with CSS-175 and LIM-011, measured on a live server for every client message of the clan and social
/// ranges (0x0A00 – 0x0CFF): each route is flooded from its own session after leaving the world, so the server's
/// stale-request counter shows exactly how many frames passed the route's bucket (the shared `social` bucket's
/// burst, one for `SymbolUpload` at 10 tokens, the `chat` burst for `RoomSay`) and the first frame over the flood
/// threshold disconnects the session without passing.
#[tokio::test]
async fn css_176_every_social_route_spends_its_live_bucket_and_disconnects() {
    use cs_net::limits::SYMBOL_UPLOAD_ID;
    use cs_proto::{MessageClass, SessionState};
    let routes: Vec<_> = (0x0a00..=0x0cff)
        .filter_map(cs_proto::client_message_info)
        .map(|info| {
            let message = checked_sample(info.name)
                .or_else(|| zero_message(info.id))
                .unwrap_or_else(|| panic!("no sample for {}", info.name));
            assert_eq!(message.id(), info.id);
            (info, message)
        })
        .collect();
    assert!(routes.len() >= 64, "{} routes", routes.len());
    let accounts: Vec<String> = (0..routes.len()).map(|index| format!("Route{index}")).collect();
    let (_temp, config, tls) = fixture(&[], "");
    seed(&config, &accounts.iter().map(String::as_str).collect::<Vec<_>>());
    let limits = config.limits.clone();
    let server = Server::start(config).await.unwrap();
    for (index, ((info, message), account)) in routes.into_iter().zip(&accounts).enumerate() {
        assert_eq!(info.states, [SessionState::InWorld], "{}", info.name);
        let expected_class = if info.name == "RoomSay" {
            MessageClass::Chat
        } else {
            MessageClass::Social
        };
        assert_eq!(info.class, expected_class, "{}", info.name);
        let rate = limits.rate(info.class);
        let passes = if info.id == SYMBOL_UPLOAD_ID {
            1
        } else {
            u64::from(rate.burst)
        };
        let from = 100 + u8::try_from(index).unwrap();
        let (mut bot, enter) = timeout(WAIT, select_character(&server, &tls, from, account))
            .await
            .unwrap();
        bot.zone_ready(enter.zone).await.unwrap();
        assert!(matches!(
            bot.return_to_character_select().await.unwrap(),
            LeaveAnswer::CharacterList(_)
        ));
        let before = server.stale_world_requests();
        timeout(WAIT, async {
            for _ in 0..rate.flood_limit() {
                loop {
                    match bot.send(message.clone()) {
                        Ok(()) => break,
                        Err(BotError::QueueFull) => tokio::task::yield_now().await,
                        Err(error) => panic!("{}: {error}", info.name),
                    }
                }
            }
        })
        .await
        .unwrap();
        bot.send(message).unwrap();
        assert!(
            matches!(
                timeout(WAIT, bot.recv()).await.unwrap(),
                Err(BotError::Disconnected(DisconnectReason::ProtocolError))
            ),
            "{} must disconnect one message over the threshold",
            info.name,
        );
        assert_eq!(
            server.stale_world_requests() - before,
            passes,
            "{} passed the wrong number of frames",
            info.name
        );
    }
    server.shutdown().await.unwrap();
}

/// BLS-008 with MSG-161 and LIM-011 on a live server: the four sale board requests are class `items` and share
/// one bucket. Flooding them in turn after leaving the world passes exactly the `items` burst and the first frame
/// over the flood threshold disconnects.
#[tokio::test]
async fn bls_008_sale_board_requests_share_the_items_bucket_and_disconnect() {
    use cs_proto::{
        MessageClass, SaleBoardQuery, SaleBoardRegister, SaleBoardRemove, SaleBoardTrade, SaleKind,
    };
    let requests = [
        ClientMessage::SaleBoardQuery(SaleBoardQuery {
            seq: 1,
            kind: SaleKind::Sell,
            page: 0,
            open: true,
        }),
        ClientMessage::SaleBoardRegister(SaleBoardRegister {
            seq: 2,
            kind: SaleKind::Sell,
            title: "Probe".into(),
            memo: String::new(),
            price: 1,
        }),
        ClientMessage::SaleBoardRemove(SaleBoardRemove {
            seq: 3,
            kind: SaleKind::Sell,
            post: 1,
        }),
        ClientMessage::SaleBoardTrade(SaleBoardTrade {
            seq: 4,
            kind: SaleKind::Sell,
            post: 1,
            fee: 0,
        }),
    ];
    for request in &requests {
        let info = cs_proto::client_message_info(request.id()).unwrap();
        assert_eq!(info.class, MessageClass::Items, "{}", info.name);
    }
    let (_temp, config, tls) = fixture(&[], "");
    let rate = config.limits.rate(MessageClass::Items);
    seed(&config, &["Board"]);
    let server = Server::start(config).await.unwrap();
    let (mut bot, enter) = timeout(WAIT, select_character(&server, &tls, 53, "Board"))
        .await
        .unwrap();
    bot.zone_ready(enter.zone).await.unwrap();
    assert!(matches!(
        bot.return_to_character_select().await.unwrap(),
        LeaveAnswer::CharacterList(_)
    ));
    let before = server.stale_world_requests();
    timeout(WAIT, async {
        for message in requests.iter().cycle().take(rate.flood_limit() as usize) {
            loop {
                match bot.send(message.clone()) {
                    Ok(()) => break,
                    Err(BotError::QueueFull) => tokio::task::yield_now().await,
                    Err(error) => panic!("failed to send a board request: {error}"),
                }
            }
        }
    })
    .await
    .unwrap();
    bot.send(requests[0].clone()).unwrap();
    assert!(matches!(
        timeout(WAIT, bot.recv()).await.unwrap(),
        Err(BotError::Disconnected(DisconnectReason::ProtocolError))
    ));
    assert_eq!(server.stale_world_requests() - before, u64::from(rate.burst));
    server.shutdown().await.unwrap();
}

fn log() -> &'static LogGuard {
    static LOG: OnceLock<LogGuard> = OnceLock::new();
    LOG.get_or_init(|| {
        cs_platform::log::init(LogSettings {
            console: false,
            ring_buffer_lines: 1024,
            ..LogSettings::default()
        })
        .unwrap()
    })
}

#[tokio::test]
async fn t_lim_03_auto_blocks_expire_blocklist_reloads_and_violation_logs_coalesce() {
    let logs = log().ring_buffer();
    let (temp, config, tls) = fixture(
        &[
            "limits.max_connections_per_ip=1",
            "limits.auto_block_violations=5",
            "limits.auto_block_duration=2s",
            "limits.blocklist_poll_interval=20ms",
        ],
        "[limits]\nblocklist_file = 'blocklist.txt'\n",
    );
    let blocklist = temp.path().join("blocklist.txt");
    assert_eq!(config.limits.blocklist_file.as_ref(), Some(&blocklist));
    fs::write(&blocklist, "127.0.0.41\n").unwrap();
    let interval = config.limits.violation_log_interval;
    assert_eq!(interval, Duration::from_secs(60));
    let server = Server::start(config).await.unwrap();
    let login = server.login_addr().unwrap();
    let offender = 42;
    let address_field = format!("address={} ", source(offender).ip());
    let lines = || {
        logs.snapshot()
            .into_iter()
            .filter(|line| line.contains("limit violations") && line.contains(&address_field))
            .collect::<Vec<_>>()
    };

    refused(login, &tls, 41).await;
    let held = begin(login, &tls, offender, Role::Login).await;
    refused(login, &tls, offender).await;
    // The refusal above is the first logged strike.
    let after_first = Instant::now();
    for _ in 1..5 {
        refused(login, &tls, offender).await;
    }
    close(held).await;
    for _ in 0..12 {
        refused(login, &tls, offender).await;
    }
    assert_eq!(lines().len(), 1);
    assert!(lines()[0].contains("refused_concurrent=1"));

    timeout(WAIT, async {
        loop {
            match connect(login, &tls, offender).await {
                Ok(bot) => break close(bot).await,
                Err(BotError::Connect(cs_net::ConnectError::Tls(_))) => {
                    sleep(Duration::from_millis(25)).await;
                }
                Err(error) => panic!("unexpected connect error {error}"),
            }
        }
    })
    .await
    .expect("automatic block did not expire");

    fs::write(&blocklist, "127.0.0.44/31\n").unwrap();
    timeout(WAIT, async {
        while logs
            .snapshot()
            .iter()
            .filter(|line| line.contains("block list loaded") && line.contains(&*blocklist.to_string_lossy()))
            .count()
            < 2
        {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    refused(login, &tls, 44).await;
    refused(login, &tls, 45).await;
    close(begin(login, &tls, 41, Role::Login).await).await;

    let remaining = (interval - Duration::from_millis(250)).saturating_sub(after_first.elapsed());
    sleep(remaining).await;
    assert_eq!(lines().len(), 1, "logged a second line within one minute");
    timeout(WAIT, async {
        while lines().len() == 1 {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("maintenance did not flush the accumulated violations");
    let lines = lines();
    assert_eq!(lines.len(), 2);
    assert!(lines[1].contains("refused_concurrent=4"));
    assert!(lines[1].contains("auto_blocks=1"));
    server.shutdown().await.unwrap();
}

#[test]
fn limits_dump_declares_all_keys_and_validates_costs_bounds_and_proxies() {
    let output = Command::new(env!("CARGO_BIN_EXE_cs-server"))
        .env_clear()
        .args(["config", "dump"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let dump = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        dump.lines().filter(|line| line.starts_with("limits.")).count(),
        42
    );
    for key in [
        "blocklist_file",
        "blocklist_poll_interval",
        "rate_combat_per_sec",
        "rate_combat_burst",
        "rate_items_per_sec",
        "rate_items_burst",
        "rate_social_per_sec",
        "rate_social_burst",
        "rate_war_per_sec",
        "rate_war_burst",
        "message_costs",
        "max_tracked_addresses",
        "max_auto_blocks",
        "ipv6_prefix_len",
    ] {
        assert!(
            dump.lines()
                .any(|line| line.starts_with(&format!("limits.{key} = "))),
            "{key}"
        );
    }
    assert!(dump.contains("proxy.trusted_addresses = [] [default]"));

    let load = |settings: &str| ServerConfig::load_with_env(None, &Default::default(), &[settings.as_ref()]);
    let config = load(r#"limits.message_costs=["0x0401=2", "1537=3"]"#).unwrap();
    assert_eq!(config.limits.message_costs, [(0x0401, 2), (0x0601, 3)].into());
    let config = load(r#"proxy.trusted_addresses=["127.0.0.55", "::1"]"#).unwrap();
    assert_eq!(
        config.trusted_proxies,
        [
            "127.0.0.55".parse::<std::net::IpAddr>().unwrap(),
            "::1".parse().unwrap()
        ]
    );
    for bad in [
        r#"limits.message_costs=["0x0401=6"]"#,
        r#"limits.message_costs=["1025=0"]"#,
        r#"limits.message_costs=["0x0401=1", "1025=1"]"#,
        r#"limits.message_costs=["0x10000=1"]"#,
        r#"limits.message_costs=["1025"]"#,
        "limits.max_tracked_addresses=1999",
        "limits.max_auto_blocks=0",
        "limits.ipv6_prefix_len=129",
        "limits.blocklist_poll_interval=0s",
        "limits.rate_combat_burst=10001",
        r#"proxy.trusted_addresses=["localhost"]"#,
    ] {
        assert!(load(bad).is_err(), "accepted {bad}");
    }
}

#[test]
fn t_css_19_each_route_stays_disconnected_over_sixty_seconds_of_flooding() {
    use cs_net::PreDecodeDecision::{Accept, ProtocolError};
    use cs_net::limits::{LimitsConfig, ManualClock, MessageLimiter, SYMBOL_UPLOAD_ID};
    use std::sync::Arc;

    let config = LimitsConfig::default();
    for info in (0x0a00..=0x0cff).filter_map(cs_proto::client_message_info) {
        let clock = ManualClock::new();
        let mut limiter = MessageLimiter::with_clock(&config, Arc::new(clock.clone()));
        let rate = config.rate(info.class);
        let mut accepts = 0;
        let mut disconnected = false;
        for _ in 0..60 {
            for _ in 0..=rate.flood_limit() {
                let decision = limiter.check(info.id, info);
                if disconnected {
                    assert_eq!(decision, ProtocolError, "{}", info.name);
                } else {
                    accepts += u32::from(decision == Accept);
                    disconnected = decision == ProtocolError;
                }
            }
            clock.advance(Duration::from_secs(1));
        }
        assert!(disconnected, "{}", info.name);
        assert_eq!(
            accepts,
            if info.id == SYMBOL_UPLOAD_ID {
                1
            } else {
                rate.burst
            },
            "{}",
            info.name
        );
    }
}
