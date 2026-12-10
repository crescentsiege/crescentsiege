//! Operator drills against the real `cs-server` binary, run as a realm runs it: behind a TCP
//! forwarder that sends PROXY v2 headers (NET-005), with headless players over TLS on loopback.
//! The forwarder here is a small relay in the test: it accepts each player's connection on its
//! public port, connects to the server from its own listed address (127.0.0.2), writes the PROXY
//! v2 header naming the player's address, then copies bytes both ways, as HAProxy with
//! `send-proxy-v2` does. The world ticket sends players back to it (`world.public_port`).
//!
//! - OPS-031: `cs-server backup` repeated while four players walk, fight, trade and change zones
//!   on a one-second save interval, one backup per round overlapping committed writes. Each
//!   backup passes the integrity check, holds the state of the last save before it, and starts a
//!   fresh server process where the same characters log in where that save put them and play on.
//! - SRV-003, SRV-002, OPS-030: `cs-server shutdown --countdown 30s` through the status socket
//!   with players online: every player hears 30, 10 and 5 seconds, then `Disconnect{shutdown}`;
//!   the moves and inventory changes made during the countdown are saved; the process exits 0
//!   well inside countdown + `shutdown_save_timeout` + 30 s; a restart finds everyone where they
//!   were. Then `--stop-file`, and a SIGTERM during an operator's countdown.
//! - OPS-030, SRV-002, SRV-031: the container image's command line, working directory and paths,
//!   with every operator command of the hosting guide run as `docker exec` runs it (the same
//!   binary as a second process, the same user and working directory), and a static check that
//!   `docker exec` reaches the status socket.
//!
//! Waits are on conditions (log lines, files, messages, process exit); the only timed bounds are
//! the ones a requirement measures.

#![allow(clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Write as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};

use cs_bot::proto::{
    ClientMessage, DisconnectReason, EnterWorld, EntityId, EntityKind, EntitySpawn, Hello, Inventory,
    InventoryReason, ItemCode, ItemInst, ItemMove, LoginFailReason, MoveInput, MoveMode, Pos, Role,
    ServerMessage, TradeOffer, TradePhase, TradeReason, TradeSide, ZoneReady,
};
use cs_bot::{Bot, BotError, BotTls};
use cs_pack_core::Role as AssetRole;
use cs_server::config::{ServerConfig, default_status_socket};
use cs_server::ops::shutdown::SHUTDOWN_NOTICE;
use cs_storage::{CharId, CharacterState, InventorySlot, ItemInstance, ItemPlace, NewCharacter};
use rcgen::PublicKeyData as _;
use tokio::io::AsyncWriteExt as _;
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use super::login_network::{PASSWORD, hello, write_identity};
use super::ops_network::{failed, free_port, next_notice, notices_until_disconnect, succeeded};
use super::{
    BuiltRelease, Duration, Instant, ReleaseOverrides, STANDARD, SqliteStorage, Storage, TempDir, WAIT,
    build_synthetic_release, cmd_with_clean_env, password,
};
use base64::Engine as _;

/// The name the test certificate is issued for.
const HOST: &str = "login.synthetic.test";
/// The forwarder's own address, the one `proxy.trusted_addresses` lists.
const FORWARDER: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);
const BLADE: u32 = 1001;
const RATIONS: u32 = 1002;
/// Where the warps of [`drill_release`] put a traveller.
const ARRIVAL: [(u16, [f32; 3]); 2] = [(1, [20.0, 0.0, 4.0]), (2, [24.0, 0.875, 24.0])];

const FIRST_ZONE: &str = r"
format = 1
start = { position = [4.0, 0.0, 4.0], heading = 0.0 }

[[warp]]
id = 1
trigger = { rects = [[20.25, 3.75, 21.0, 4.25]] }
to_zone = 2
to_position = [24.0, 0.875, 24.0]

[[spawn]]
template = 7
position = [4.0, 0.0, 5.0]
heading = 0.0
respawn_mode = 'never'

[[spawn]]
template = 7
position = [5.0, 0.0, 4.0]
heading = 0.0
respawn_mode = 'never'

[[spawn]]
template = 7
position = [3.0, 0.0, 4.0]
heading = 0.0
respawn_mode = 'never'

[[spawn]]
template = 7
position = [3.0, 0.0, 5.0]
heading = 0.0
respawn_mode = 'never'
";

const SECOND_ZONE: &str = r"
format = 1
start = { position = [16.0, 0.875, 16.0], heading = 0.0 }

[[warp]]
id = 1
trigger = { rects = [[24.25, 23.75, 25.0, 24.25]] }
to_zone = 1
to_position = [20.0, 0.0, 4.0]
";

const ITEMS: &str = "
[[row]]
id = 1001
name = 'items.blade'
category = 'weapon'
slots = [0]
durability_max = 100
[[row]]
id = 1002
name = 'items.rations'
price = 12
weight = 1
stack_max = 8
";

/// A signed release with blades, rations, four one-hit-point monsters that drop a blade, and a
/// warp each way between the two zones.
fn drill_release() -> BuiltRelease {
    drill_release_with(None)
}

/// [`drill_release`] with a profile values file (`profile/<file>.toml`) added.
fn drill_release_with(profile_values: Option<(&'static str, &str)>) -> BuiltRelease {
    build_synthetic_release(ReleaseOverrides {
        sign_with_realm_file: true,
        profile_values,
        extra_files: BTreeMap::from([
            ("tables/items.toml", ITEMS),
            ("tables/drop_tables.toml", "[[row]]\nid = 11\n"),
            (
                "tables/drop_entries.toml",
                "[[row]]\ntable = 11\nindex = 0\nkind = 'item'\nvalue = 1001\nchance = 1000000\n",
            ),
            (
                "tables/npc_templates.toml",
                "[[row]]\nid = 7\nkind = 'monster'\nnation = 2\n",
            ),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid = 7\naggression = 'peaceful'\nhp_max = 1\ndrop_table = 11\n",
            ),
            ("zones/synthetic.cszsrv", FIRST_ZONE),
            ("zones/synthetic-second.cszsrv", SECOND_ZONE),
        ]),
        omit_assets: vec!["tables/equipment_slots.cstbl"],
        asset_roles: BTreeMap::from([
            ("tables/drop_tables.cstbl", AssetRole::Server),
            ("tables/drop_entries.cstbl", AssetRole::Server),
        ]),
        ..Default::default()
    })
}

// ---------------------------------------------------------------------------------------------
// The forwarder
// ---------------------------------------------------------------------------------------------

/// A TCP forwarder in front of the realm, sending PROXY v2 on every connection.
struct Forwarder {
    public: SocketAddr,
    upstream: Arc<Mutex<Option<SocketAddr>>>,
    accept: tokio::task::JoinHandle<()>,
}

impl Forwarder {
    async fn start() -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let public = listener.local_addr().unwrap();
        let upstream = Arc::new(Mutex::new(None::<SocketAddr>));
        let target = upstream.clone();
        let accept = tokio::spawn(async move {
            while let Ok((client, player)) = listener.accept().await {
                let server = *target.lock().unwrap();
                if let Some(server) = server {
                    tokio::spawn(relay(client, player, public, server));
                }
            }
        });
        Self {
            public,
            upstream,
            accept,
        }
    }

    /// Forwards new connections to the server listening on `port`.
    fn point_at(&self, port: u16) {
        *self.upstream.lock().unwrap() = Some(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
    }
}

impl Drop for Forwarder {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

/// One forwarded connection: from the forwarder's address, the header, then the bytes.
async fn relay(mut client: TcpStream, player: SocketAddr, public: SocketAddr, server: SocketAddr) {
    let Ok(socket) = TcpSocket::new_v4() else { return };
    if socket.bind(SocketAddr::from((FORWARDER, 0))).is_err() {
        return;
    }
    let Ok(mut upstream) = socket.connect(server).await else {
        return;
    };
    if upstream.write_all(&proxy_v2(player, public)).await.is_err() {
        return;
    }
    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
}

/// The PROXY v2 header of a TCP over IPv4 connection from `source` to `destination`.
fn proxy_v2(source: SocketAddr, destination: SocketAddr) -> Vec<u8> {
    let (SocketAddr::V4(source), SocketAddr::V4(destination)) = (source, destination) else {
        panic!("the drills forward IPv4 loopback only");
    };
    let mut header = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
    header.extend_from_slice(&[0x21, 0x11, 0, 12]);
    header.extend_from_slice(&source.ip().octets());
    header.extend_from_slice(&destination.ip().octets());
    header.extend_from_slice(&source.port().to_be_bytes());
    header.extend_from_slice(&destination.port().to_be_bytes());
    header
}

/// A player's own address, as the forwarder's header names it; distinct across the drills.
fn player_source() -> Ipv4Addr {
    static NEXT: AtomicU16 = AtomicU16::new(1);
    let [high, low] = NEXT.fetch_add(1, Ordering::Relaxed).to_be_bytes();
    Ipv4Addr::new(127, 77, high, low)
}

// ---------------------------------------------------------------------------------------------
// The server process
// ---------------------------------------------------------------------------------------------

/// A `cs-server run` process this test started. Dropping it kills it if it still runs.
struct ServerProcess {
    child: Child,
    log: PathBuf,
    port: u16,
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        // A failed drill shows the end of the server's log.
        if std::thread::panicking() {
            let log = self.log_text();
            let tail: Vec<&str> = log.lines().rev().take(60).collect();
            eprintln!("--- {} (last lines) ---", self.log.display());
            for line in tail.into_iter().rev() {
                eprintln!("{line}");
            }
        }
    }
}

impl ServerProcess {
    /// Runs `cs-server <args>` from `workdir`, with standard error in `log`, after
    /// `configure(port)` has put the listener port in the configuration; waits for the ready
    /// line. A parallel test can take a free port first; only that case is tried again.
    async fn start(workdir: &Path, log: &Path, args: &[OsString], configure: impl Fn(u16)) -> Self {
        for attempt in 1.. {
            let port = free_port();
            configure(port);
            let child = cmd_with_clean_env()
                .current_dir(workdir)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(File::create(log).unwrap())
                .spawn()
                .unwrap();
            let mut process = Self {
                child,
                log: log.to_path_buf(),
                port,
            };
            let deadline = Instant::now() + WAIT;
            loop {
                let text = process.log_text();
                if text.contains("cs-server ready") {
                    return process;
                }
                if let Some(status) = process.child.try_wait().unwrap() {
                    if attempt < 5 && text.to_ascii_lowercase().contains("address already in use") {
                        break;
                    }
                    panic!("cs-server exited early with {status}:\n{text}");
                }
                assert!(Instant::now() < deadline, "server not ready:\n{text}");
                sleep(Duration::from_millis(25)).await;
            }
        }
        unreachable!()
    }

    fn log_text(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// `SIGTERM`, as `systemctl stop` and `docker stop` send it, to this process only.
    fn terminate(&self) {
        let status = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success(), "kill -TERM failed");
    }

    /// The exit status, waiting at most `limit`.
    async fn exit(&mut self, limit: Duration) -> ExitStatus {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "the server did not exit within {limit:?}:\n{}",
                self.log_text()
            );
            sleep(Duration::from_millis(25)).await;
        }
    }

    /// Exits 0 after a stop, with the clean-exit line last.
    async fn exits_cleanly(&mut self) {
        let status = self.exit(WAIT).await;
        let log = self.log_text();
        assert!(status.success(), "exit {status:?}\n{log}");
        assert!(log.contains("cs-server stopped cleanly"), "{log}");
    }
}

// ---------------------------------------------------------------------------------------------
// The realm: configuration, state directory and players
// ---------------------------------------------------------------------------------------------

/// The signed release the realm serves: a directory and the realm file that verifies it.
#[derive(Clone)]
struct Release {
    dir: PathBuf,
    realm_file: PathBuf,
}

impl Release {
    fn of(built: &BuiltRelease) -> Self {
        Self {
            dir: built.root.clone(),
            realm_file: built.realm_file.clone().unwrap(),
        }
    }
}

/// The game server's configuration file, in the shape of the hosting guide's `server.toml`,
/// on loopback behind the forwarder. `world`, `server` and `log` add keys to their sections
/// (`log` comes last, so it may also add sections of its own).
fn realm_toml(
    port: u16,
    public_port: u16,
    release: &Release,
    db: &Path,
    world: &str,
    server: &str,
    log: &str,
) -> String {
    format!(
        r#"[login]
address = "127.0.0.1"
port = {port}
open_registration = false
argon2_memory_kib = 19456
argon2_iterations = 1

[world]
id = 1
name = "Example World"
address = "127.0.0.1"
port = {port}
public_host = "127.0.0.1"
public_port = {public_port}
{world}

[tls]
cert = "server.crt"
key_file = "server.key"

[content]
release_dir = "{release_dir}"
realm_file = "{realm_file}"

[storage]
path = "{db}"

[server]
{server}

[proxy]
trusted_addresses = ["{FORWARDER}"]

[log]
level = "info"
console = true
{log}
"#,
        release_dir = release.dir.display(),
        realm_file = release.realm_file.display(),
        db = db.display(),
    )
}

/// The certificate pin of the key in `dir`, as the realm file's `tls_pins` carries it.
fn pinned(key_file: &Path) -> BotTls {
    let key = rcgen::KeyPair::from_pem(&fs::read_to_string(key_file).unwrap()).unwrap();
    let digest = ring::digest::digest(&ring::digest::SHA256, &key.subject_public_key_info());
    BotTls::pinned(&[&STANDARD.encode(digest.as_ref())]).unwrap()
}

/// A realm's state directory (configuration, TLS identity, database) and its forwarder.
struct Realm {
    _dir: TempDir,
    state: PathBuf,
    config: PathBuf,
    db: PathBuf,
    release: Release,
    world: String,
    server: String,
    /// Keys of `[log]`, and sections after it.
    log: String,
    tls: BotTls,
    forwarder: Forwarder,
    starts: usize,
}

/// One character a drill seeds: its place, and a stack of rations in the first bag slot.
struct Seat {
    account: &'static str,
    hero: &'static str,
    zone: u16,
    position: [f32; 3],
}

/// A seeded character and the address its player connects from.
#[derive(Clone)]
struct Player {
    account: &'static str,
    id: CharId,
    source: Ipv4Addr,
}

impl Realm {
    async fn new(release: &Release, world: &str, server: &str) -> Self {
        let dir = TempDir::new().unwrap();
        let state = fs::canonicalize(dir.path()).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
        write_identity(&state);
        let realm = Self {
            config: state.join("server.toml"),
            db: state.join("realm.sqlite"),
            tls: pinned(&state.join("server.key")),
            state,
            _dir: dir,
            release: release.clone(),
            world: world.to_owned(),
            server: server.to_owned(),
            log: String::new(),
            forwarder: Forwarder::start().await,
            starts: 0,
        };
        realm.write_config(0);
        realm
    }

    fn write_config(&self, port: u16) {
        let toml = realm_toml(
            port,
            self.forwarder.public.port(),
            &self.release,
            &self.db,
            &self.world,
            &self.server,
            &self.log,
        );
        fs::write(&self.config, toml).unwrap();
    }

    /// Accounts with `PASSWORD`, and their characters, written before the first start.
    fn seed(&self, seats: &[Seat]) -> Vec<Player> {
        let config = ServerConfig::load(Some(&self.config), &[]).unwrap();
        let db = SqliteStorage::open_default(&self.db).unwrap();
        let hash = password::hash(PASSWORD, &config.login.password_hash).unwrap();
        let mut serials = db.reserve_item_serials(1).unwrap();
        seats
            .iter()
            .map(|seat| {
                let account = db.create_account(seat.account, &hash).unwrap();
                let rations = InventorySlot {
                    place: ItemPlace { area: 1, index: 0 },
                    item: ItemInstance {
                        serial: serials.next().unwrap(),
                        item: RATIONS,
                        count: 3,
                        durability: 0,
                        state: 0,
                        expires: None,
                        props: Vec::new(),
                    },
                };
                let id = db
                    .create_character(&NewCharacter {
                        account_id: account.id,
                        world: 1,
                        slot: 0,
                        name: seat.hero.to_owned(),
                        nation: 1,
                        race: 1,
                        class: 1,
                        appearance: vec![],
                        state: CharacterState {
                            zone: seat.zone,
                            position: seat.position,
                            hp: 100,
                            mp: 50,
                            inventory: vec![rations].into(),
                            ..CharacterState::default()
                        },
                    })
                    .unwrap()
                    .id;
                Player {
                    account: seat.account,
                    id,
                    source: player_source(),
                }
            })
            .collect()
    }

    /// `cs-server run --config <file>` with `extra` arguments, ready, and the forwarder on it.
    async fn start(&mut self, extra: &[&str]) -> ServerProcess {
        self.starts += 1;
        let log = self.state.join(format!("server-{}.log", self.starts));
        let mut args: Vec<OsString> = vec!["run".into(), "--config".into(), self.config.clone().into()];
        args.extend(extra.iter().map(OsString::from));
        let process = ServerProcess::start(&self.state, &log, &args, |port| self.write_config(port)).await;
        self.forwarder.point_at(process.port);
        process
    }

    /// `cs-server <args> --config <file>`: an operator's command, as a second process.
    fn cli(&self, args: &[&str]) -> Output {
        cmd_with_clean_env()
            .current_dir(&self.state)
            .args(args)
            .arg("--config")
            .arg(&self.config)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    /// The player logs in through the forwarder, takes a ticket and enters the world with the
    /// character; the server sends the player back through the forwarder for the world.
    async fn enter(&self, player: &Player) -> InWorld {
        enter_through(self.forwarder.public, &self.tls, player, PASSWORD).await
    }
}

fn last_saves(db: &rusqlite::Connection, players: &[Player]) -> Vec<i64> {
    players
        .iter()
        .map(|player| {
            db.query_row(
                "SELECT last_saved_at FROM characters WHERE id = ?1",
                [i64::try_from(player.id.as_u64()).unwrap()],
                |row| row.get(0),
            )
            .unwrap()
        })
        .collect()
}

/// A player in the world.
struct InWorld {
    bot: Bot,
    enter: EnterWorld,
    inventory: Inventory,
    entities: Vec<EntitySpawn>,
    /// The next movement sequence number.
    seq: u16,
    /// The next item request sequence number.
    item_seq: u16,
}

impl InWorld {
    fn me(&self) -> EntityId {
        self.enter.entity
    }

    /// A walk to `to`. The zone takes it at its next tick, or before the save if the player
    /// leaves or the server shuts down first (SRV-003, Q-1690): [`Self::sees_move`] on another
    /// player, or the saved position, shows that it was taken.
    fn step(&mut self, to: [f32; 3]) {
        self.seq = self.seq.wrapping_add(1);
        self.bot.move_input(walk(to, self.seq)).unwrap();
    }

    /// Waits until this player is shown `mover` at `to`: the zone has applied that move. (A
    /// move report still queued when its player leaves or the server saves for a shutdown is
    /// applied before the save (Q-1690), but only once the server has read it: a drill that
    /// drops its players' connections right after a step waits for this first.)
    async fn sees_move(&mut self, mover: EntityId, to: [f32; 3]) {
        receive(&mut self.bot, "the applied move", |message| match message {
            ServerMessage::EntityMove(movement) if movement.id == mover && movement.position == to => {
                Some(())
            }
            _ => None,
        })
        .await;
    }

    /// Waits until the server has read every message this player sent before: a request
    /// answered through its zone, after them on the same connection.
    async fn read_by_server(&mut self, other: EntityId) {
        self.bot.target_hp(other).unwrap();
        receive(
            &mut self.bot,
            "the target's hit points",
            |message| match message {
                ServerMessage::TargetHp(reply) if reply.id == other => Some(()),
                _ => None,
            },
        )
        .await;
    }

    /// Walks into the warp of the current zone and loads the zone it leads to: the arrival.
    async fn hop(&mut self, zone: u16) -> (u16, [f32; 3]) {
        let into = if zone == 1 {
            [20.4, 0.0, 4.0]
        } else {
            [24.4, 0.0, 24.0]
        };
        self.seq = self.seq.wrapping_add(1);
        self.bot.move_input(walk(into, self.seq)).unwrap();
        let change = receive(&mut self.bot, "the zone change", |message| match message {
            ServerMessage::ZoneChange(change) => Some(change),
            _ => None,
        })
        .await;
        arrive(&mut self.bot, change.zone).await;
        (change.zone, change.position)
    }

    /// Strikes a one-hit-point monster and picks up the blade its corpse drops.
    async fn kill_and_loot(&mut self, monster: EntityId) -> (Pos, ItemInst) {
        self.bot.attack_start(monster).unwrap();
        let loot = receive(&mut self.bot, "the loot", |message| match message {
            ServerMessage::LootAvailable(loot) if loot.corpse == Some(monster) => Some(loot),
            _ => None,
        })
        .await;
        self.bot.open_loot(loot.bundle).unwrap();
        let index = receive(&mut self.bot, "the loot contents", |message| match message {
            ServerMessage::LootContents(contents) if contents.bundle == loot.bundle => contents
                .entries
                .iter()
                .find(|entry| entry.item == BLADE)
                .map(|entry| entry.index),
            _ => None,
        })
        .await;
        let seq = self.next_item_seq();
        self.bot.take_loot(seq, loot.bundle, Some(index)).unwrap();
        let picked = receive(&mut self.bot, "the picked-up blade", |message| match message {
            ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::PickUp => update
                .changes
                .into_iter()
                .find(|change| change.inst.as_ref().is_some_and(|inst| inst.item == BLADE)),
            _ => None,
        })
        .await;
        self.item_ok(seq).await;
        (picked.pos, picked.inst.unwrap())
    }

    fn next_item_seq(&mut self) -> u16 {
        self.item_seq = self.item_seq.wrapping_add(1);
        self.item_seq
    }

    async fn item_ok(&mut self, seq: u16) {
        let code = receive(&mut self.bot, "the item result", |message| match message {
            ServerMessage::ItemResult(result) if result.seq == seq => Some(result.code),
            _ => None,
        })
        .await;
        assert_eq!(code, ItemCode::Ok, "item request {seq}");
    }

    /// The monsters this player was shown on entry.
    fn monsters(&self) -> Vec<EntityId> {
        self.entities
            .iter()
            .filter(|spawn| spawn.kind == EntityKind::Monster)
            .map(|spawn| spawn.id)
            .collect()
    }
}

fn walk(position: [f32; 3], seq: u16) -> MoveInput {
    MoveInput {
        seq,
        tick: u32::MAX,
        position,
        heading: 0.0,
        mode: MoveMode::Walk,
        speed: None,
    }
}

/// The next message that `pick` accepts, skipping the rest.
async fn receive<T>(bot: &mut Bot, what: &str, mut pick: impl FnMut(ServerMessage) -> Option<T>) -> T {
    timeout(WAIT, async {
        loop {
            match bot.recv().await {
                Ok(message) => {
                    if let Some(value) = pick(message) {
                        return value;
                    }
                }
                Err(error) => panic!("waiting for {what}: {error}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {what} within the wait"))
}

/// `ZoneReady`, then everything up to `ZoneEntered`: the inventory and the entities shown.
async fn arrive(bot: &mut Bot, zone: u16) -> (Option<Inventory>, Vec<EntitySpawn>) {
    bot.send(ClientMessage::ZoneReady(ZoneReady { zone })).unwrap();
    let mut inventory = None;
    let mut entities = Vec::new();
    receive(bot, "the zone entry", |message| match message {
        ServerMessage::Inventory(value) => {
            inventory = Some(value);
            None
        }
        ServerMessage::EntitySpawn(spawn) => {
            entities.push(spawn);
            None
        }
        ServerMessage::ZoneEntered(_) => Some(()),
        _ => None,
    })
    .await;
    (inventory, entities)
}

/// A new connection from `source` through the forwarder at `forwarder`, past `Hello`.
async fn connect(forwarder: SocketAddr, tls: &BotTls, source: Ipv4Addr, role: Role) -> Bot {
    let mut bot = timeout(
        WAIT,
        Bot::connect_from(forwarder, HOST, tls.clone(), SocketAddr::from((source, 0))),
    )
    .await
    .expect("no TLS session through the forwarder")
    .unwrap();
    timeout(WAIT, bot.hello(Hello { role, ..hello() }))
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    bot
}

/// One login through the forwarder: the server's answer.
async fn login(
    forwarder: SocketAddr,
    tls: &BotTls,
    source: Ipv4Addr,
    account: &str,
    password: &str,
) -> (Bot, cs_bot::LoginAnswer) {
    let mut bot = connect(forwarder, tls, source, Role::Login).await;
    let answer = timeout(WAIT, bot.login(account, password))
        .await
        .unwrap()
        .unwrap();
    (bot, answer)
}

async fn enter_through(forwarder: SocketAddr, tls: &BotTls, player: &Player, password: &str) -> InWorld {
    let (login, answer) = login(forwarder, tls, player.source, player.account, password).await;
    answer.unwrap_or_else(|fail| panic!("{} could not log in: {fail:?}", player.account));
    enter_after_login(login, forwarder, tls, player).await
}

/// The rest of [`enter_through`] once `login` is logged in: the ticket, the world, the entry.
async fn enter_after_login(mut login: Bot, forwarder: SocketAddr, tls: &BotTls, player: &Player) -> InWorld {
    let ticket = timeout(WAIT, login.select_server(1)).await.unwrap().unwrap();
    // `world.public_port`: the world ticket sends the player back through the forwarder.
    assert_eq!(ticket.port, forwarder.port());
    let mut bot = connect(forwarder, tls, player.source, Role::World).await;
    timeout(WAIT, bot.ticket(&ticket.ticket)).await.unwrap().unwrap();
    let enter = timeout(WAIT, bot.select_character(player.id.as_u64()))
        .await
        .unwrap()
        .unwrap();
    let (inventory, entities) = arrive(&mut bot, enter.zone).await;
    drop(login);
    InWorld {
        bot,
        enter,
        inventory: inventory.expect("an inventory on entry"),
        entities,
        seq: 0,
        item_seq: 0,
    }
}

/// `giver` hands `item` at `at` to `taker` in a two-sided trade.
async fn trade(giver: &mut InWorld, taker: &mut InWorld, at: Pos, item: &ItemInst) {
    open_trade(giver, taker).await;
    offer(giver, taker, at, item).await;
    giver.bot.decide_trade().unwrap();
    taker.bot.decide_trade().unwrap();
    for peer in [&mut *giver, &mut *taker] {
        receive(&mut peer.bot, "the finished trade", |message| match message {
            ServerMessage::TradeState(state) if state.state == TradePhase::None => {
                assert_eq!(state.reason, Some(TradeReason::Done));
                Some(())
            }
            _ => None,
        })
        .await;
    }
}

/// `giver` asks `taker` to trade, `taker` accepts, and both see the trade open.
async fn open_trade(giver: &mut InWorld, taker: &mut InWorld) {
    let (from, to) = (giver.me(), taker.me());
    // A player asks at most once per `trade.ask_interval` (3 s by default): `busy` until then.
    loop {
        giver.bot.ask_trade(to).unwrap();
        let reason = receive(
            &mut giver.bot,
            "the asker's trade state",
            |message| match message {
                ServerMessage::TradeState(state) => Some(state.reason),
                _ => None,
            },
        )
        .await;
        match reason {
            None => break,
            Some(TradeReason::Busy) => sleep(Duration::from_millis(100)).await,
            Some(reason) => panic!("the trade request was refused: {reason:?}"),
        }
    }
    receive(&mut taker.bot, "the trade request", |message| match message {
        ServerMessage::TradeAsked(ask) if ask.from == from => Some(()),
        _ => None,
    })
    .await;
    taker.bot.answer_trade(true).unwrap();
    for peer in [&mut *giver, &mut *taker] {
        receive(&mut peer.bot, "the open trade", |message| match message {
            ServerMessage::TradeState(state) if state.state == TradePhase::Open => Some(()),
            _ => None,
        })
        .await;
    }
}

/// `giver` offers `item` at `at` in the open trade, and `taker` sees the offer.
async fn offer(giver: &mut InWorld, taker: &mut InWorld, at: Pos, item: &ItemInst) {
    let seq = giver.next_item_seq();
    giver
        .bot
        .offer_trade(TradeOffer {
            seq,
            at,
            serial: item.serial,
            count: item.count,
        })
        .unwrap();
    receive(&mut taker.bot, "the offer", |message| match message {
        ServerMessage::TradeOffers(offer)
            if offer.side == TradeSide::Partner
                && offer.items.iter().any(|offered| offered.inst == *item) =>
        {
            Some(())
        }
        _ => None,
    })
    .await;
}

/// An inventory as comparable rows: place, serial, item and count.
type Rows = BTreeSet<(u8, u16, u64, u32, u32)>;

fn stored_rows(slots: &[InventorySlot]) -> Rows {
    slots
        .iter()
        .map(|slot| {
            (
                slot.place.area,
                slot.place.index,
                slot.item.serial,
                slot.item.item,
                slot.item.count,
            )
        })
        .collect()
}

fn shown_rows(inventory: &Inventory) -> Rows {
    inventory
        .slots
        .iter()
        .map(|slot| {
            (
                slot.pos.area,
                slot.pos.index,
                slot.inst.serial,
                slot.inst.item,
                slot.inst.count,
            )
        })
        .collect()
}

fn blades(rows: &Rows) -> Vec<u64> {
    rows.iter()
        .filter(|row| row.3 == BLADE)
        .map(|row| row.2)
        .collect()
}

/// What a database holds for a character: zone, position and inventory rows.
#[derive(Debug, Clone, PartialEq)]
struct Saved {
    zone: u16,
    position: [f32; 3],
    rows: Rows,
}

/// Each player's character as the database at `db` holds it (no server may be running on it).
fn saved(db: &Path, players: &[Player]) -> Vec<Saved> {
    let storage = SqliteStorage::open_default(db).unwrap();
    players
        .iter()
        .map(|player| {
            let state = storage.load_character(player.id).unwrap().unwrap().state;
            Saved {
                zone: state.zone,
                position: state.position,
                rows: stored_rows(&state.inventory),
            }
        })
        .collect()
}

/// The entry matches the save exactly: zone, position and every item in its place.
#[track_caller]
fn entered_as_saved(player: &InWorld, saved: &Saved, who: &str) {
    assert_eq!(
        (player.enter.zone, player.enter.position),
        (saved.zone, saved.position),
        "{who} entered elsewhere than the save"
    );
    assert_eq!(
        shown_rows(&player.inventory),
        saved.rows,
        "{who}'s inventory differs from the save"
    );
}

/// Every login reached the server with the player's own address, never the forwarder's.
#[track_caller]
fn logins_carry_player_addresses(log: &str, players: &[Player]) {
    for player in players {
        assert!(
            log.lines()
                .any(|line| line.contains("event=\"login\"")
                    && line.contains(&format!("ip={} ", player.source))),
            "no login of {} from {}:\n{log}",
            player.account,
            player.source
        );
    }
    assert!(!log.contains(&format!("ip={FORWARDER} ")), "{log}");
}

// ---------------------------------------------------------------------------------------------
// OPS-031: backups while bots play, restored into fresh servers
// ---------------------------------------------------------------------------------------------

/// A backup and the live database's last saves just before it started and just after it ended.
struct Backup {
    path: PathBuf,
    /// The live database committed writes while the backup ran (`PRAGMA data_version` moved).
    overlapped: bool,
    before: Vec<i64>,
    after: Vec<i64>,
}

/// `cs-server backup <file>`, watched for writes the server committed meanwhile.
fn backup(config: &Path, workdir: &Path, db: &Path, path: &Path, players: &[Player]) -> Backup {
    let watcher =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let version = || -> i64 {
        watcher
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .unwrap()
    };
    let (start, before) = (version(), last_saves(&watcher, players));
    let output = cmd_with_clean_env()
        .current_dir(workdir)
        .arg("backup")
        .arg(path)
        .arg("--config")
        .arg(config)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let printed = succeeded(&output);
    assert!(printed.starts_with("backed up "), "{printed}");
    let (end, after) = (version(), last_saves(&watcher, players));
    Backup {
        path: path.to_path_buf(),
        overlapped: end != start,
        before,
        after,
    }
}

/// Backups one after another until `done` is set and one of them overlapped committed writes:
/// that one is kept, the others removed. Returns it and how many ran.
fn backups_while_playing(
    config: PathBuf,
    workdir: PathBuf,
    db: PathBuf,
    players: Vec<Player>,
    name: String,
    done: Arc<AtomicBool>,
) -> (Backup, usize) {
    let deadline = Instant::now() + WAIT;
    let mut kept: Option<Backup> = None;
    let mut taken = 0;
    while kept.is_none() || !done.load(Ordering::Acquire) {
        assert!(
            Instant::now() < deadline,
            "no backup overlapped a committed write in {taken} tries"
        );
        taken += 1;
        let path = workdir.join("backups").join(format!("{name}-{taken}.sqlite"));
        let taken_backup = backup(&config, &workdir, &db, &path, &players);
        if kept.is_none() && taken_backup.overlapped {
            kept = Some(taken_backup);
        } else {
            fs::remove_file(&path).unwrap();
        }
    }
    (kept.unwrap(), taken)
}

/// What a backup must hold, by round: the restore point is the last save before the backup.
#[derive(Debug, Clone)]
struct RestorePoint {
    name: String,
    path: PathBuf,
    /// For a backup taken once the round's saves were all in, the saves it was checked to hold
    /// then (the round's trades, zone change and walk); the restored copy must hold the same.
    /// `None` for a backup taken during the round, checked against the bounds below.
    exact: Option<Vec<Saved>>,
    /// Each character's `last_saved_at` lies within these bounds.
    bounds: Vec<(i64, i64)>,
    /// Blades handed to the partner by earlier rounds, all at the partner.
    traded: Vec<u64>,
    /// The blade of the round under way, if any: at the fighter, at the partner, or not yet
    /// looted, but in one place at most.
    in_play: Option<u64>,
}

const FIGHTER: usize = 0;
const PARTNER: usize = 1;
const TRAVELLER: usize = 2;
const WALKER: usize = 3;

fn drill_seats() -> [Seat; 4] {
    [
        Seat {
            account: "Fighter",
            hero: "Swordhand",
            zone: 1,
            position: [4.0, 0.0, 4.0],
        },
        Seat {
            account: "Partner",
            hero: "Tradewind",
            zone: 1,
            position: [5.0, 0.0, 5.0],
        },
        Seat {
            account: "Traveller",
            hero: "Wayfarer",
            zone: 1,
            position: [20.0, 0.0, 4.0],
        },
        Seat {
            account: "Walker",
            hero: "Strider",
            zone: 1,
            position: [8.0, 0.0, 8.0],
        },
    ]
}

/// The restore point holds: integrity aside, which `restore` checks on the restored file.
#[track_caller]
fn check_restore_point(point: &RestorePoint, saves: &[Saved], last: &[i64]) {
    let name = &point.name;
    for (index, (at, (low, high))) in last.iter().zip(&point.bounds).enumerate() {
        assert!(
            low <= at && at <= high,
            "{name}: character {index} last saved at {at}, outside the backup's run {low}..={high}"
        );
    }
    if let Some(exact) = &point.exact {
        assert_eq!(
            saves,
            exact.as_slice(),
            "{name}: not the last saves before the backup"
        );
    }
    let fighter = blades(&saves[FIGHTER].rows);
    let partner = blades(&saves[PARTNER].rows);
    for serial in &point.traded {
        assert!(partner.contains(serial), "{name}: traded blade {serial} lost");
        assert!(
            !fighter.contains(serial),
            "{name}: traded blade {serial} duplicated"
        );
    }
    let mut all: Vec<u64> = fighter.iter().chain(&partner).copied().collect();
    all.sort_unstable();
    let mut expected: Vec<u64> = point.traded.iter().chain(&point.in_play).copied().collect();
    expected.sort_unstable();
    assert!(
        all.iter().all(|serial| expected.contains(serial)),
        "{name}: blades {all:?}, expected only {expected:?}"
    );
    all.dedup();
    assert_eq!(
        all.len(),
        fighter.len() + partner.len(),
        "{name}: a blade is in two places"
    );
    let traveller = &saves[TRAVELLER];
    assert!(
        ARRIVAL.contains(&(traveller.zone, traveller.position)),
        "{name}: the traveller was saved between zones: {traveller:?}"
    );
}

/// Restores `point` into a fresh state directory and server process: the copy passes the
/// integrity check, holds the restore point, and the same characters log in where it put them
/// and play on; the play is saved.
async fn restore(point: RestorePoint, release: Release, players: Vec<Player>) {
    let name = point.name.clone();
    let mut realm = Realm::new(&release, "", "shutdown_countdown = \"0s\"").await;
    // As the guide says: the backup alone, in an empty state directory, owner-only.
    fs::copy(&point.path, &realm.db).unwrap();
    fs::set_permissions(&realm.db, fs::Permissions::from_mode(0o600)).unwrap();
    {
        let db = rusqlite::Connection::open(&realm.db).unwrap();
        let integrity: String = db
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(integrity, "ok", "{name}");
        let last = last_saves(&db, &players);
        drop(db);
        check_restore_point(&point, &saved(&realm.db, &players), &last);
    }
    let restored = saved(&realm.db, &players);

    let mut server = realm.start(&[]).await;
    let mut entered = Vec::new();
    for (player, save) in players.iter().zip(&restored) {
        let in_world = realm.enter(player).await;
        entered_as_saved(&in_world, save, &format!("{name}: {}", player.account));
        entered.push(in_world);
    }
    // Play on: a fight and its loot, a zone change, a walk.
    let monster = entered[FIGHTER].monsters()[0];
    let (_, blade) = entered[FIGHTER].kill_and_loot(monster).await;
    let traveller = &mut entered[TRAVELLER];
    let (zone, arrival) = traveller.hop(traveller.enter.zone).await;
    let walker = &mut entered[WALKER];
    let walked = [walker.enter.position[0] + 0.4, 0.0, walker.enter.position[2]];
    walker.step(walked);
    let mover = walker.me();
    entered[FIGHTER].sees_move(mover, walked).await;
    drop(entered);

    server.terminate();
    server.exits_cleanly().await;
    logins_carry_player_addresses(&server.log_text(), &players);
    let after = saved(&realm.db, &players);
    assert!(
        blades(&after[FIGHTER].rows).contains(&blade.serial),
        "{name}: the loot after the restore was not saved"
    );
    assert_eq!(
        (after[TRAVELLER].zone, after[TRAVELLER].position),
        (zone, arrival),
        "{name}"
    );
    assert_eq!(after[WALKER].position, walked, "{name}");
}

/// OPS-031: repeated online backups while four players walk, fight, trade and change zones with
/// saves every second; each backup is restored into a fresh server process and played on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ops_031_backups_while_players_play_restore_into_fresh_servers() {
    let built = drill_release();
    let release = Release::of(&built);
    // Saves every second: the backups overlap a steady burst of save transactions, besides the
    // trades and zone changes the players make.
    let mut realm = Realm::new(&release, "save_interval = \"1s\"", "shutdown_countdown = \"0s\"").await;
    let players = realm.seed(&drill_seats());
    fs::create_dir(realm.state.join("backups")).unwrap();
    fs::set_permissions(realm.state.join("backups"), fs::Permissions::from_mode(0o700)).unwrap();
    let mut server = realm.start(&[]).await;
    let mut entered = Vec::new();
    for player in &players {
        entered.push(realm.enter(player).await);
    }
    let monsters = entered[FIGHTER].monsters();
    assert_eq!(monsters.len(), 4, "the fighter sees the four monsters");

    let mut points = Vec::new();
    let mut traded = Vec::new();
    let mut traveller_zone = 1;
    let mut walker_at = [8.0, 0.0, 8.0];
    for round in 1..=2_usize {
        let done = Arc::new(AtomicBool::new(false));
        let during = tokio::task::spawn_blocking({
            let (config, workdir, db) = (realm.config.clone(), realm.state.clone(), realm.db.clone());
            let (players, done) = (players.clone(), done.clone());
            move || {
                backups_while_playing(
                    config,
                    workdir,
                    db,
                    players,
                    format!("round-{round}-during"),
                    done,
                )
            }
        });

        // The round's play: a kill and its loot, the loot traded, a zone change, a walk.
        let (at, blade) = entered[FIGHTER].kill_and_loot(monsters[round - 1]).await;
        let (fighter, rest) = entered.split_at_mut(PARTNER);
        trade(&mut fighter[FIGHTER], &mut rest[0], at, &blade).await;
        let (zone, _) = entered[TRAVELLER].hop(traveller_zone).await;
        traveller_zone = zone;
        walker_at[0] += 0.4;
        entered[WALKER].step(walker_at);
        done.store(true, Ordering::Release);

        let (during, taken) = during.await.unwrap();
        assert!(during.overlapped);
        eprintln!("round {round}: {taken} backups while playing");
        points.push(RestorePoint {
            name: format!("round {round}, during play"),
            path: during.path,
            exact: None,
            bounds: during.before.into_iter().zip(during.after).collect(),
            traded: traded.clone(),
            in_play: Some(blade.serial),
        });
        traded.push(blade.serial);

        // Once the walk is saved, every save of the round is in: the next backup's restore
        // point is exactly the round's end.
        let walker = players[WALKER].id.as_u64();
        let deadline = Instant::now() + WAIT;
        loop {
            let x: f64 = rusqlite::Connection::open(&realm.db)
                .unwrap()
                .query_row(
                    "SELECT pos_x FROM characters WHERE id = ?1",
                    [i64::try_from(walker).unwrap()],
                    |row| row.get(0),
                )
                .unwrap();
            if (x - f64::from(walker_at[0])).abs() < 1e-4 {
                break;
            }
            assert!(Instant::now() < deadline, "the walk was never saved");
            sleep(Duration::from_millis(50)).await;
        }
        let path = realm
            .state
            .join("backups")
            .join(format!("round-{round}-end.sqlite"));
        let end = {
            let (config, workdir, db, path, players) = (
                realm.config.clone(),
                realm.state.clone(),
                realm.db.clone(),
                path.clone(),
                players.clone(),
            );
            tokio::task::spawn_blocking(move || backup(&config, &workdir, &db, &path, &players))
                .await
                .unwrap()
        };
        let exact = {
            let copy = TempDir::new().unwrap();
            let file = copy.path().join("copy.sqlite");
            fs::copy(&path, &file).unwrap();
            saved(&file, &players)
        };
        // The round's end: the partner holds every traded blade, the traveller is where the
        // last warp put it, the walker where it last walked.
        assert_eq!(blades(&exact[PARTNER].rows), traded);
        assert!(blades(&exact[FIGHTER].rows).is_empty());
        assert_eq!(exact[TRAVELLER].zone, traveller_zone);
        assert_eq!(exact[WALKER].position, walker_at);
        points.push(RestorePoint {
            name: format!("round {round}, end"),
            path,
            exact: Some(exact),
            bounds: end.before.into_iter().zip(end.after).collect(),
            traded: traded.clone(),
            in_play: None,
        });
    }
    drop(entered);
    server.terminate();
    server.exits_cleanly().await;
    logins_carry_player_addresses(&server.log_text(), &players);

    // Each backup in its own fresh server process, side by side.
    let mut restores = JoinSet::new();
    for point in points {
        restores.spawn(restore(point, release.clone(), players.clone()));
    }
    while let Some(result) = restores.join_next().await {
        result.unwrap();
    }
    drop(built);
}

// OPS-031 over months: the start-up check, a restore from an older backup, scheduled backups.
#[path = "data_safety.rs"]
mod data_safety;

// ---------------------------------------------------------------------------------------------
// SRV-003, OPS-030: drain and restart
// ---------------------------------------------------------------------------------------------

/// Reads `bot` until `pick` accepts a message, noting the shutdown notices it passes.
async fn until<T>(
    bot: &mut Bot,
    heard: &mut Vec<String>,
    what: &str,
    mut pick: impl FnMut(&ServerMessage) -> Option<T>,
) -> Result<T, DisconnectReason> {
    timeout(WAIT, async {
        loop {
            let message = match bot.recv().await {
                Ok(message) => message,
                Err(BotError::Disconnected(reason)) => return Err(reason),
                Err(error) => panic!("waiting for {what}: {error}"),
            };
            if let ServerMessage::Notice(notice) = &message
                && notice.text.as_deref() == Some(SHUTDOWN_NOTICE)
            {
                assert_eq!(notice.kind, "system");
                heard.push(notice.args.first().cloned().unwrap_or_default());
            }
            if let Some(value) = pick(&message) {
                return Ok(value);
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {what} within the wait"))
}

/// A player's part in a drain: hears the countdown start, walks to `to` and moves its rations
/// to bag slot 7 during it, then hears the rest until the disconnect.
async fn drained(mut player: InWorld, to: [f32; 3]) -> (Vec<String>, DisconnectReason) {
    let mut heard = Vec::new();
    until(&mut player.bot, &mut heard, "the countdown", |message| {
        matches!(message, ServerMessage::Notice(notice) if notice.text.as_deref() == Some(SHUTDOWN_NOTICE))
            .then_some(())
    })
    .await
    .expect("disconnected before the countdown");

    // The zone takes the move at its next tick, long before the countdown ends; the saved
    // position checks it.
    player.step(to);

    let rations = player
        .inventory
        .slots
        .iter()
        .find(|slot| slot.inst.item == RATIONS)
        .unwrap()
        .clone();
    let seq = player.next_item_seq();
    player
        .bot
        .move_item(ItemMove {
            seq,
            from: rations.pos.clone(),
            to: Pos { area: 1, index: 7 },
            serial: rations.inst.serial,
            count: 0,
        })
        .unwrap();
    let code = until(
        &mut player.bot,
        &mut heard,
        "the item move",
        |message| match message {
            ServerMessage::ItemResult(result) if result.seq == seq => Some(result.code),
            _ => None,
        },
    )
    .await
    .expect("disconnected during the countdown");
    assert_eq!(code, ItemCode::Ok);

    let reason = until(&mut player.bot, &mut heard, "the disconnect", |_| None::<()>)
        .await
        .unwrap_err();
    (heard, reason)
}

fn drain_seats() -> [Seat; 3] {
    [
        Seat {
            account: "Sentry",
            hero: "Lookout",
            zone: 1,
            position: [6.0, 0.0, 6.0],
        },
        Seat {
            account: "Keeper",
            hero: "Gatewarden",
            zone: 1,
            position: [10.0, 0.0, 6.0],
        },
        Seat {
            account: "Rover",
            hero: "Farstep",
            zone: 2,
            position: [16.0, 0.875, 16.0],
        },
    ]
}

/// SRV-003, SRV-002, OPS-030: `cs-server shutdown --countdown 30s` with three players online
/// warns each at 30, 10 and 5 s, saves the moves and inventory changes made during the
/// countdown, exits 0 well inside countdown + save timeout + 30 s, and a restart on the same
/// database finds every player where they were.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn srv_003_ops_030_an_operator_drain_saves_everyone_and_a_restart_finds_them_there() {
    let built = drill_release();
    let release = Release::of(&built);
    // The defaults: a 60 s countdown (the command's own replaces it) and a 120 s save timeout.
    let mut realm = Realm::new(&release, "", "").await;
    let players = realm.seed(&drain_seats());
    let mut server = realm.start(&[]).await;
    let config = ServerConfig::load(Some(&realm.config), &[]).unwrap();
    assert_eq!(config.server.shutdown_countdown, Duration::from_secs(60));
    let save_timeout = config.server.shutdown_save_timeout;
    assert_eq!(save_timeout, Duration::from_secs(120));

    let mut entered = Vec::new();
    for player in &players {
        entered.push(realm.enter(player).await);
    }
    let targets: Vec<[f32; 3]> = entered
        .iter()
        .map(|player| [player.enter.position[0] + 0.4, 0.0, player.enter.position[2]])
        .collect();

    let countdown = Duration::from_secs(30);
    let started = Instant::now();
    assert_eq!(
        succeeded(&realm.cli(&["shutdown", "--countdown", "30s"])),
        "shutdown scheduled in 30s\n"
    );
    let mut drains = JoinSet::new();
    for (player, to) in entered.into_iter().zip(targets.clone()) {
        drains.spawn(drained(player, to));
    }
    while let Some(result) = drains.join_next().await {
        let (heard, reason) = result.unwrap();
        assert_eq!(
            heard,
            ["30", "10", "5"],
            "every player hears the start and each mark"
        );
        assert_eq!(reason, DisconnectReason::Shutdown);
    }
    // OPS-030: the whole stop fits the stop timeout this configuration needs.
    let bound = countdown + save_timeout + Duration::from_secs(30);
    let status = server.exit(bound.saturating_sub(started.elapsed())).await;
    let stopped = started.elapsed();
    let log = server.log_text();
    assert!(status.success(), "exit {status:?}\n{log}");
    assert!(log.contains("cs-server stopped cleanly"), "{log}");
    assert!(stopped >= countdown, "the countdown was cut short: {stopped:?}");
    // The saves and the rest of the stop after the countdown. With the realm's defaults the
    // stop timeout is 60 + 120 + 30 = 210 s; normal saves must use a small part of the 120.
    let drain = stopped - countdown;
    eprintln!("shutdown --countdown 30s: command to exit {stopped:?}, after the countdown {drain:?}");
    assert!(
        drain < save_timeout / 4,
        "saving three players took {drain:?} of the {save_timeout:?} save timeout"
    );
    assert!(
        Duration::from_secs(60) + drain + Duration::from_secs(30) < Duration::from_secs(210),
        "with the default countdown the stop would not fit the realm's 210 s"
    );
    logins_carry_player_addresses(&log, &players);

    // The moves and the item moves made during the countdown are saved.
    let after = saved(&realm.db, &players);
    for ((save, to), player) in after.iter().zip(&targets).zip(&players) {
        assert_eq!(save.position, *to, "{}'s last move", player.account);
        assert!(
            save.rows
                .iter()
                .any(|row| (row.0, row.1, row.3) == (1, 7, RATIONS)),
            "{}'s item move: {:?}",
            player.account,
            save.rows
        );
    }

    // A restart on the same database: everyone enters where they were, with what they had.
    let mut server = realm.start(&[]).await;
    let mut entered = Vec::new();
    for (player, save) in players.iter().zip(&after) {
        let in_world = realm.enter(player).await;
        entered_as_saved(&in_world, save, player.account);
        entered.push(in_world);
    }
    drop(entered);
    // Nobody left to warn: the configured countdown ends at once.
    server.terminate();
    server.exits_cleanly().await;
    drop(built);
}

/// SRV-003: the stop file starts the drain as SIGTERM does, and a SIGTERM during an operator's
/// `cs-server shutdown` countdown skips the rest of it, as a second signal; both save and exit 0.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn srv_003_a_stop_file_drains_and_a_sigterm_skips_an_operator_countdown() {
    let built = drill_release();
    let release = Release::of(&built);
    let mut realm = Realm::new(&release, "", "shutdown_countdown = \"5s\"").await;
    let players = realm.seed(&[
        Seat {
            account: "Lamplighter",
            hero: "Wickman",
            zone: 1,
            position: [6.0, 0.0, 6.0],
        },
        Seat {
            account: "Watchman",
            hero: "Nightwatch",
            zone: 1,
            position: [7.0, 0.0, 7.0],
        },
    ]);
    let stop = realm.state.join("stop");
    let stop_arg = stop.to_str().unwrap().to_owned();

    // The stop file: the configured 5 s countdown, the save, exit 0, the file removed.
    let mut server = realm.start(&["--stop-file", &stop_arg]).await;
    let mut player = realm.enter(&players[0]).await;
    let watcher = realm.enter(&players[1]).await;
    // Q-1690: no wait for the move to show: the stop file's countdown leaves the server time to
    // read it, and a move still queued at the save is applied before it.
    let first = [6.4, 0.0, 6.0];
    player.step(first);
    File::create(&stop).unwrap();
    for bot in [player.bot, watcher.bot] {
        let (heard, reason) = notices_until_disconnect(bot).await;
        assert_eq!(heard, ["5"]);
        assert_eq!(reason, DisconnectReason::Shutdown);
    }
    server.exits_cleanly().await;
    assert!(!stop.exists(), "the server removes the stop file it acted on");
    let after = saved(&realm.db, &players);
    assert_eq!(after[0].position, first);

    // `cs-server shutdown --countdown 10m`, then SIGTERM: the rest of the countdown is skipped.
    let mut server = realm.start(&["--stop-file", &stop_arg]).await;
    let mut player = realm.enter(&players[0]).await;
    entered_as_saved(&player, &after[0], "after the stop file");
    let mut watcher = realm.enter(&players[1]).await;
    let second = [6.8, 0.0, 6.0];
    player.step(second);
    let started = Instant::now();
    assert_eq!(
        succeeded(&realm.cli(&["shutdown", "--countdown", "10m"])),
        "shutdown scheduled in 600s\n"
    );
    for bot in [&mut player.bot, &mut watcher.bot] {
        assert_eq!(next_notice(bot).await, Ok("600".to_owned()));
    }
    // SRV-003 (Q-1690): a move sent right before the signal lands in the save, whether a tick
    // or the save's own pass over the queue applies it. Waiting until the server has read it
    // keeps the drill from racing the signal against the socket.
    let third = [7.2, 0.0, 6.0];
    player.step(third);
    player.read_by_server(watcher.me()).await;
    server.terminate();
    for bot in [player.bot, watcher.bot] {
        let (heard, reason) = notices_until_disconnect(bot).await;
        assert!(heard.is_empty(), "no countdown after the skip: {heard:?}");
        assert_eq!(reason, DisconnectReason::Shutdown);
    }
    server.exits_cleanly().await;
    assert!(started.elapsed() < Duration::from_secs(600));
    assert!(
        server.log_text().contains("skipping the rest of the countdown"),
        "{}",
        server.log_text()
    );
    assert_eq!(saved(&realm.db, &players)[0].position, third);
    drop(built);
}

// ---------------------------------------------------------------------------------------------
// OPS-030, SRV-002, SRV-031: the container's command line and the operator's `docker exec`
// ---------------------------------------------------------------------------------------------

const CONTAINERFILE: &str = include_str!("../../../../deploy/container/Containerfile");
const GUIDE: &str = include_str!("../../../../docs/hosting.md");

/// The JSON array of the runtime stage's last `<instruction> [...]` line: an exec form.
fn exec_form(instruction: &str) -> Vec<String> {
    let line = CONTAINERFILE
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(instruction)?.strip_prefix(' '))
        .unwrap_or_else(|| panic!("no {instruction} in the Containerfile"));
    serde_json::from_str(line).unwrap_or_else(|_| panic!("{instruction} is not in exec form: {line}"))
}

/// The value of the runtime stage's last `<instruction> <value>` line.
fn instruction(name: &str) -> String {
    CONTAINERFILE
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
        .unwrap_or_else(|| panic!("no {name} in the Containerfile"))
        .trim()
        .to_owned()
}

/// The image as the container runtime starts it: its user, working directory, volumes, stop
/// signal and command line; and the paths of the hosting guide's `server.toml`.
struct Image {
    entrypoint: Vec<String>,
    cmd: Vec<String>,
    workdir: String,
    volumes: Vec<String>,
    user: (u32, u32),
}

fn image() -> Image {
    let (uid, gid) = instruction("USER")
        .split_once(':')
        .map(|(uid, gid)| (uid.parse().unwrap(), gid.parse().unwrap()))
        .expect("USER names a numeric uid:gid");
    Image {
        entrypoint: exec_form("ENTRYPOINT"),
        cmd: exec_form("CMD"),
        workdir: instruction("WORKDIR"),
        volumes: exec_form("VOLUME"),
        user: (uid, gid),
    }
}

/// The database path of the hosting guide's `server.toml`.
fn guide_database() -> String {
    GUIDE
        .lines()
        .find_map(|line| line.strip_prefix("path = \""))
        .and_then(|rest| rest.strip_suffix('"'))
        .expect("the guide's server.toml sets [storage] path")
        .to_owned()
}

/// OPS-030, SRV-031: what can be checked of the image without a container runtime. The server
/// is the container's first process in exec form and stops on SIGTERM; it runs unprivileged as
/// the user that owns the state volume; the status socket the guide's configuration gives lives
/// in that volume, in a directory the server makes owner-only; and `docker exec`, which runs as
/// the container's user unless told otherwise, is that same user, so it can open the socket
/// (the server also serves root, for `docker exec -u 0`).
#[test]
fn ops_030_docker_exec_reaches_the_status_socket_as_the_image_user() {
    let image = image();
    assert_eq!(image.entrypoint, ["/usr/local/bin/cs-server"]);
    assert_eq!(image.cmd, ["run", "--config", "/etc/cs-server/server.toml"]);
    assert_eq!(instruction("STOPSIGNAL"), "SIGTERM");
    // Unprivileged, and the same ids as the account the image makes.
    assert_ne!(image.user.0, 0, "the image runs as root");
    assert!(CONTAINERFILE.contains(&format!("groupadd --gid {} cs-server", image.user.1)));
    assert!(CONTAINERFILE.contains(&format!(
        "useradd --no-create-home --uid {} --gid cs-server",
        image.user.0
    )));
    // That account owns the state volume, closed to everyone else.
    assert!(CONTAINERFILE.contains("install -d -m 0700 -o cs-server -g cs-server /var/lib/cs-server "));
    assert_eq!(image.workdir, "/var/lib/cs-server");
    assert!(image.volumes.contains(&image.workdir));
    // The guide's configuration keeps the database, and so the status socket, in that volume.
    let database = guide_database();
    let socket = default_status_socket(Path::new(&database));
    assert_eq!(socket, Path::new("/var/lib/cs-server/run/cs-server.sock"));
    assert!(socket.starts_with(&image.workdir));
    // The guide's `docker exec` commands run as the container's user and name the same file.
    for line in GUIDE.lines().filter(|line| line.contains("docker exec ")) {
        assert!(!line.contains(" -u ") && !line.contains("--user"), "{line}");
    }
    assert!(GUIDE.contains("docker exec cs-server cs-server status --config /etc/cs-server/server.toml"));
    // The guide runs the container with the stop timeout of OPS-030, as the unit does.
    assert!(GUIDE.contains("--stop-timeout 210"));
}

/// The container's filesystem, rooted in a temporary directory: `/etc/cs-server` (read-only in
/// the container), `/srv/cs/releases` and `/var/lib/cs-server`, the volume and working
/// directory, made as the image makes it.
struct ContainerRoot {
    _dir: TempDir,
    root: PathBuf,
}

impl ContainerRoot {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        Self { _dir: dir, root }
    }

    /// `path` of the container, under the root.
    fn at(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }
}

fn copy_tree(source: &Path, target: &Path) {
    if source.is_dir() {
        fs::create_dir_all(target).unwrap();
        for entry in fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            copy_tree(&entry.path(), &target.join(entry.file_name()));
        }
    } else {
        fs::copy(source, target).unwrap();
    }
}

/// `docker exec [-i] cs-server cs-server <args> --config /etc/cs-server/server.toml`: the same
/// binary as a second process, in the image's working directory, with `stdin` if given.
fn exec(workdir: &Path, config: &Path, args: &[&str], stdin: Option<&str>) -> Output {
    let mut child = cmd_with_clean_env()
        .current_dir(workdir)
        .args(args)
        .arg("--config")
        .arg(config)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(text) = stdin {
        child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    }
    child.wait_with_output().unwrap()
}

/// The password a `--generate-password` create printed, after its `created account` line.
fn printed_password(stdout: &str, name: &str) -> String {
    let mut lines = stdout.lines();
    let created = lines.next().unwrap_or_default();
    assert!(
        created.starts_with("created account id=") && created.ends_with(&format!(" name={name}")),
        "{stdout}"
    );
    let password = lines
        .next()
        .and_then(|line| line.strip_prefix("password: "))
        .unwrap_or_else(|| panic!("no password line: {stdout}"))
        .to_owned();
    assert_eq!(lines.next(), None, "{stdout}");
    // Four groups of letters and digits, 20 in all, none easy to misread.
    let groups: Vec<&str> = password.split('-').collect();
    assert_eq!(groups.len(), 4, "{password}");
    assert_eq!(groups.concat().len(), 20, "{password}");
    assert!(
        groups
            .concat()
            .chars()
            .all(|c| c.is_ascii_alphanumeric() && !"0O1l".contains(c)),
        "{password}"
    );
    password
}

/// A command that needs the running server fails cleanly when none runs.
#[track_caller]
fn refused_without_a_server(output: &Output, socket: &Path) {
    let stderr = failed(output);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.starts_with("cs-server: no server answers on the status socket ")
            && stderr.contains(socket.to_str().unwrap()),
        "{stderr}"
    );
    assert!(!stderr.contains("panicked"), "{stderr}");
}

/// OPS-030, SRV-002, SRV-031: the container's command line and paths, run on the real binary
/// (the container runtime is not available here), with the hosting guide's operator commands
/// sent as `docker exec` sends them: `account create --generate-password`, `set-password` on
/// standard input (`docker exec -i`), `ban` and `unban`, `status`, `notice` and `shutdown`;
/// then the live-only ones fail cleanly once the server is gone, and an account still can be
/// made on the stopped realm.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ops_030_the_container_command_line_and_docker_exec_operator_commands() {
    let image = image();
    let built = drill_release();
    let container = ContainerRoot::new();
    let etc = container.at("/etc/cs-server");
    let releases = container.at("/srv/cs/releases");
    let workdir = container.at(&image.workdir);
    fs::create_dir_all(&etc).unwrap();
    // As the image makes them: the volume and its backups directory owner-only.
    for dir in [workdir.clone(), workdir.join("backups")] {
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    copy_tree(&built.root, &releases.join("1"));
    fs::copy(
        built.realm_file.as_ref().unwrap(),
        etc.join("example-realm.csrealm"),
    )
    .unwrap();
    write_identity(&etc);
    let tls = pinned(&etc.join("server.key"));
    let database = container.at(&guide_database());
    let release = Release {
        dir: releases.join("1"),
        realm_file: PathBuf::from("example-realm.csrealm"),
    };
    // The command line of the image, with the configuration file in the re-rooted `/etc`.
    let config = container.at(&image.cmd[2]);
    let forwarder = Forwarder::start().await;
    let write_config = |port: u16| {
        let toml = realm_toml(
            port,
            forwarder.public.port(),
            &release,
            &database,
            "",
            "shutdown_countdown = \"3s\"",
            "",
        );
        fs::write(&config, toml).unwrap();
    };
    write_config(0);
    let docker_exec = |args: &[&str], stdin: Option<&str>| exec(&workdir, &config, args, stdin);

    // Before the first start, as `docker run --rm` would run the guide's offline steps.
    succeeded(&docker_exec(&["migrate"], None));
    const RESIDENT_PASSWORD: &str = "resident drill password";
    let password_file = workdir.join("resident-password");
    fs::write(&password_file, RESIDENT_PASSWORD).unwrap();
    fs::set_permissions(&password_file, fs::Permissions::from_mode(0o600)).unwrap();
    succeeded(&docker_exec(
        &[
            "account",
            "create",
            "Resident",
            "--password-file",
            password_file.to_str().unwrap(),
        ],
        None,
    ));
    fs::remove_file(&password_file).unwrap();

    // `docker run`: ENTRYPOINT + CMD from WORKDIR, and nothing else.
    let mut args: Vec<OsString> = image.cmd.iter().map(OsString::from).collect();
    args[2] = config.clone().into_os_string();
    let mut server =
        ServerProcess::start(&workdir, &workdir.join("container.log"), &args, write_config).await;
    forwarder.point_at(server.port);
    let socket = workdir.join("run").join("cs-server.sock");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&socket), 0o600);
    assert_eq!(mode(socket.parent().unwrap()), 0o700);

    // account create --generate-password: the printed password logs the invitee in.
    let created = succeeded(&docker_exec(
        &["account", "create", "Invitee", "--generate-password"],
        None,
    ));
    let generated = printed_password(&created, "Invitee");
    let from = player_source();
    let (_, answer) = login(forwarder.public, &tls, from, "Invitee", &generated).await;
    answer.unwrap();

    // set-password: five wrong guesses from five addresses lock the account (ACC-004), so the
    // right password is refused; a reset on standard input ends the lockout at once.
    for _ in 0..5 {
        let (_, answer) = login(
            forwarder.public,
            &tls,
            player_source(),
            "Invitee",
            "a wrong guess",
        )
        .await;
        assert_eq!(answer.unwrap_err().reason, LoginFailReason::BadCredentials);
    }
    let (_, answer) = login(forwarder.public, &tls, player_source(), "Invitee", &generated).await;
    assert_eq!(answer.unwrap_err().reason, LoginFailReason::RateLimited);
    const RESET: &str = "a reset from the operator";
    let reset = succeeded(&docker_exec(&["account", "set-password", "Invitee"], Some(RESET)));
    assert!(
        reset.starts_with("updated password for account id=") && reset.contains(" name=Invitee"),
        "{reset}"
    );
    let (_, answer) = login(forwarder.public, &tls, player_source(), "Invitee", &generated).await;
    assert_eq!(answer.unwrap_err().reason, LoginFailReason::BadCredentials);
    let (_, answer) = login(forwarder.public, &tls, player_source(), "Invitee", RESET).await;
    answer.unwrap();

    // ban: the online player is disconnected and refused; unban lets the player back.
    let resident_source = player_source();
    let mut online = create_and_enter(
        forwarder.public,
        &tls,
        resident_source,
        "Resident",
        RESIDENT_PASSWORD,
    )
    .await;
    let banned = succeeded(&docker_exec(
        &["account", "ban", "Resident", "--reason", "drill"],
        None,
    ));
    assert!(banned.contains("banned account"), "{banned}");
    let reason = until(&mut online.bot, &mut Vec::new(), "the ban", |_| None::<()>)
        .await
        .unwrap_err();
    assert_eq!(reason, DisconnectReason::Banned);
    let (_, answer) = login(
        forwarder.public,
        &tls,
        resident_source,
        "Resident",
        RESIDENT_PASSWORD,
    )
    .await;
    assert_eq!(answer.unwrap_err().reason, LoginFailReason::Banned);
    let unbanned = succeeded(&docker_exec(&["account", "unban", "Resident"], None));
    assert!(unbanned.contains("unbanned account"), "{unbanned}");
    let player = Player {
        account: "Resident",
        id: online.character,
        source: resident_source,
    };
    let mut online = enter_through(forwarder.public, &tls, &player, RESIDENT_PASSWORD).await;

    // status: the numbers, once the player shows in the world.
    let deadline = Instant::now() + WAIT;
    let status = loop {
        let status = succeeded(&docker_exec(&["status"], None));
        if status.contains("in_world 1") {
            break status;
        }
        assert!(Instant::now() < deadline, "{status}");
        sleep(Duration::from_millis(50)).await;
    };
    for part in ["uptime", "connections 1 (", "characters 1/1000", "storage queue "] {
        assert!(status.contains(part), "{part:?} missing from:\n{status}");
    }

    // notice: a GM notice to everyone in the world.
    assert_eq!(
        succeeded(&docker_exec(&["notice", "Drill notice"], None)),
        "notice sent\n"
    );
    let notice = receive(&mut online.bot, "the notice", |message| match message {
        ServerMessage::Notice(notice) if notice.kind == "gm" => Some(notice),
        _ => None,
    })
    .await;
    assert_eq!(notice.literal.as_deref(), Some("Drill notice"));

    // shutdown: the configured countdown, the drain, exit 0, the socket gone.
    assert_eq!(
        succeeded(&docker_exec(&["shutdown"], None)),
        "shutdown scheduled in 3s\n"
    );
    let (heard, reason) = notices_until_disconnect(online.bot).await;
    assert_eq!(heard, ["3"]);
    assert_eq!(reason, DisconnectReason::Shutdown);
    server.exits_cleanly().await;
    assert!(!socket.exists(), "the status socket is removed on exit");
    let log = server.log_text();
    assert!(log.contains("uid="), "{log}");
    assert!(!log.contains(&generated) && !log.contains(RESET) && !log.contains(RESIDENT_PASSWORD));

    // The live-only commands fail cleanly without a server; accounts work on the stopped realm.
    for args in [&["status"][..], &["notice", "Nobody hears this"], &["shutdown"]] {
        refused_without_a_server(&docker_exec(args, None), &socket);
    }
    let created = succeeded(&docker_exec(
        &["account", "create", "Latecomer", "--generate-password"],
        None,
    ));
    printed_password(&created, "Latecomer");
    drop(built);
}

/// A player with an account but no character yet: creates one and enters with it.
struct Created {
    bot: Bot,
    character: CharId,
}

async fn create_and_enter(
    forwarder: SocketAddr,
    tls: &BotTls,
    source: Ipv4Addr,
    account: &str,
    password: &str,
) -> Created {
    let (mut login, answer) = login(forwarder, tls, source, account, password).await;
    answer.unwrap();
    let ticket = timeout(WAIT, login.select_server(1)).await.unwrap().unwrap();
    assert_eq!(ticket.port, forwarder.port());
    let mut bot = connect(forwarder, tls, source, Role::World).await;
    timeout(WAIT, bot.ticket(&ticket.ticket)).await.unwrap().unwrap();
    let created = timeout(
        WAIT,
        bot.create_character(cs_bot::proto::CreateCharacter {
            slot: 0,
            name: "Homesteader".to_owned(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: vec![0, 0],
            stats: Vec::new(),
        }),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(created.result, cs_bot::proto::CreateCharacterReason::Ok);
    let id = created.summary.unwrap().id;
    let enter = timeout(WAIT, bot.select_character(id)).await.unwrap().unwrap();
    arrive(&mut bot, enter.zone).await;
    drop(login);
    Created {
        bot,
        character: CharId(id),
    }
}

// SRV-031, SES-001 (Q-1695): `cs-server world status`, in a file of its own.
#[path = "world_status.rs"]
mod world_status;

// Moderation drills: reports, mutes, detentions, kicks and bans, offline and live, with the audit
// trail an operator reads, and the item log a dispute needs.
#[path = "moderation.rs"]
mod moderation;
