//! A stranger's byte-level conversation with the login listener, for the `hello_login` fuzz
//! target (specs/60 TST-003) and its regression tests: everything a client can send before it
//! enters a world, driven through [`Harness::raw_connection`] into the real session code
//! (`Hello` version and extension negotiation, `Login`, `CreateAccount` with open registration,
//! the server list, world selection and the world ticket's redemption).
//!
//! A script is a list of records, each `tag: u8, len: u16 (little-endian), payload[len]`; a
//! short last record takes what is left. By `tag & 3`:
//!
//! | Tag | Record |
//! |---|---|
//! | 0 | a client frame: `id: u16` and the body, framed with a correct length prefix |
//! | 1 | raw bytes, written as they are |
//! | 2 | a `Ticket` frame: the payload as the ticket, or the last `WorldTicket` the server sent when the payload is empty |
//! | 3 | close the connection, wait for the server to finish it, and open a new one: from the source the payload's first byte chooses ([`WireScriptOptions::sources`]), or from the same one when the payload is empty |
//!
//! After a frame (tags 0 and 2) the script waits for the server's next frame or its close,
//! unless `tag & 4` is set (a pipelined frame) or the frame is a `Pong`, which has no reply.
//! At the end the connection is closed, the world tickets it was given are revoked, and the
//! script waits until the server has no connection left, so the next script starts alike.
//!
//! [`Harness::wire_script_config`] and [`Harness::seed_wire_script_account`] set up the server
//! the target and tests share: open registration, one operator extension that echoes its
//! message, and one account with a character in world 1.
//!
//! The `hello_login_variants` target puts two bytes before the script ([`WireVariantInput`]):
//! the first chooses the server ([`WireVariant`]: the realm's closed registration or open
//! registration, ACC-004 limits a script reaches, and world 1 open, in maintenance, full or
//! locked) and what changes during the script (login maintenance from the start, and at the
//! record the second byte names, maintenance switched, the hashing slots of new sources
//! filled, ACC-003 and Q-1685, and world 1 put in maintenance as `cs-server world status`
//! does, SRV-031 and Q-1695). Its scripts connect from four sources, two IPv4 addresses and
//! two IPv6 addresses of one /64, and each leaves the login limits as a restart would.

use std::net::{Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use cs_proto::{
    ClientMessage, DEFAULT_SERVER_FRAME_LIMIT, Direction, FrameReader, PROTOCOL_VERSION, ProtocolVersion,
    ServerMessage, Ticket,
};
use cs_storage::{CharacterState, NewCharacter, WorldId};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::{Harness, HarnessError};
use crate::config::{ConfigError, ServerConfig, WorldStatus};
use crate::extensions::OperatorExtension;

/// The seeded account's name and password ([`Harness::seed_wire_script_account`]).
pub const WIRE_SCRIPT_ACCOUNT: &str = "Wanderer";
pub const WIRE_SCRIPT_PASSWORD: &str = "wanderer password";
/// The world the seeded character lives in.
pub const WIRE_SCRIPT_WORLD: u16 = 1;
/// The operator extension the script server registers, and its one message, which it echoes.
pub const WIRE_SCRIPT_EXTENSION: &str = "fuzz.echo";
pub const WIRE_SCRIPT_EXTENSION_ID: u16 = 0x7001;

/// How long a script waits for a reply that does not come (a dropped message) before it goes on.
const REPLY_WAIT: Duration = Duration::from_millis(250);
/// How long a script waits for a write, or for the server to finish a closed connection.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// Records after these are ignored.
const MAX_RECORDS: usize = 64;
const MAX_CONNECTIONS: usize = 4;

/// ACC-004 limits a `hello_login_variants` script reaches: the third failure locks the account,
/// the fifth the source.
pub const WIRE_VARIANT_ACCOUNT_FAIL_LIMIT: u32 = 3;
pub const WIRE_VARIANT_IP_FAIL_LIMIT: u32 = 5;

/// The bits of a `hello_login_variants` input's first byte ([`WireVariantInput`]).
#[derive(Debug)]
pub struct WireFlags;

impl WireFlags {
    /// Open registration; without it the realm's own setting, closed (ACC-005).
    pub const OPEN_REGISTRATION: u8 = 0x01;
    /// The ACC-004 limits [`WIRE_VARIANT_ACCOUNT_FAIL_LIMIT`] and [`WIRE_VARIANT_IP_FAIL_LIMIT`];
    /// without it, limits out of reach.
    pub const LOW_FAIL_LIMITS: u8 = 0x02;
    /// World 1's state, in bits 2 and 3: open (neither), maintenance, full or locked.
    pub const WORLD_MAINTENANCE: u8 = 0x04;
    pub const WORLD_FULL: u8 = 0x08;
    pub const WORLD_LOCKED: u8 = 0x0c;
    /// Login maintenance from the start (SES-001, SES-003, SES-004).
    pub const MAINTENANCE: u8 = 0x10;
    /// At the switch record, login maintenance switches (on, or off after [`Self::MAINTENANCE`]).
    pub const SWITCH_MAINTENANCE: u8 = 0x20;
    /// From the switch record, the hashing slots new sources may take are full (ACC-003).
    pub const SWITCH_FILL_HASH: u8 = 0x40;
    /// From the switch record, world 1 is in maintenance, set live as `cs-server world status`
    /// sets it, and back to its configured status after the script (SRV-031, Q-1695).
    pub const SWITCH_WORLD_MAINTENANCE: u8 = 0x80;
}

/// World 1's state on a `hello_login_variants` server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WireWorld {
    Open,
    /// `status = "maintenance"`.
    Maintenance,
    /// Capacity 1, held by a seeded occupant ([`Harness::fill_world_for_test`]).
    Full,
    /// `status = "locked"`.
    Locked,
}

/// The configuration a `hello_login_variants` server differs in: one server per variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WireVariant {
    pub open_registration: bool,
    pub low_fail_limits: bool,
    pub world: WireWorld,
}

impl WireVariant {
    /// How many variants there are; [`Self::index`] is below it.
    pub const COUNT: usize = 16;

    /// The variant of a first byte ([`WireFlags`]).
    #[must_use]
    pub const fn from_flags(flags: u8) -> Self {
        Self {
            open_registration: flags & WireFlags::OPEN_REGISTRATION != 0,
            low_fail_limits: flags & WireFlags::LOW_FAIL_LIMITS != 0,
            world: match flags & WireFlags::WORLD_LOCKED {
                WireFlags::WORLD_MAINTENANCE => WireWorld::Maintenance,
                WireFlags::WORLD_FULL => WireWorld::Full,
                WireFlags::WORLD_LOCKED => WireWorld::Locked,
                _ => WireWorld::Open,
            },
        }
    }

    /// A distinct number below [`Self::COUNT`] for each variant: its four low flag bits.
    #[must_use]
    pub fn index(self) -> usize {
        let world = match self.world {
            WireWorld::Open => 0,
            WireWorld::Maintenance => WireFlags::WORLD_MAINTENANCE,
            WireWorld::Full => WireFlags::WORLD_FULL,
            WireWorld::Locked => WireFlags::WORLD_LOCKED,
        };
        usize::from(self.open_registration) | usize::from(self.low_fail_limits) << 1 | usize::from(world)
    }
}

/// A `hello_login_variants` input: the flags byte ([`WireFlags`]), the switch record's index,
/// and the script. Missing bytes count as zero.
#[derive(Debug, Clone)]
pub struct WireVariantInput<'a> {
    pub variant: WireVariant,
    /// What happens during the script, with no sources yet.
    pub options: WireScriptOptions,
    pub script: &'a [u8],
}

impl<'a> WireVariantInput<'a> {
    #[must_use]
    pub fn parse(data: &'a [u8]) -> Self {
        let (flags, switch, script) = match data {
            [flags, switch, script @ ..] => (*flags, *switch, script),
            [flags] => (*flags, 0, &[][..]),
            [] => (0, 0, &[][..]),
        };
        Self {
            variant: WireVariant::from_flags(flags),
            options: WireScriptOptions {
                sources: Vec::new(),
                maintenance: flags & WireFlags::MAINTENANCE != 0,
                switch_at: usize::from(switch),
                switch_maintenance: flags & WireFlags::SWITCH_MAINTENANCE != 0,
                switch_fill_hash: flags & WireFlags::SWITCH_FILL_HASH != 0,
                switch_world_maintenance: flags & WireFlags::SWITCH_WORLD_MAINTENANCE != 0,
                forget_login_limits: true,
            },
            script,
        }
    }

    /// The four sources of the `n`th input: `10.b.c.d` and `11.b.c.d` for `n = 0xAAbbccdd`
    /// (the top byte is dropped), and `2001:db8:bbcc:dd00::1` and `::2`, which share a /64
    /// and so count as one source for the login limits (ACC-003 to ACC-005).
    #[must_use]
    pub fn sources(n: u32) -> Vec<SocketAddr> {
        let [_, b, c, d] = n.to_be_bytes();
        let (bc, d0) = (u16::from_be_bytes([b, c]), u16::from(d) << 8);
        let v6 = |last: u16| SocketAddr::from((Ipv6Addr::new(0x2001, 0x0db8, bc, d0, 0, 0, 0, last), 40000));
        vec![
            SocketAddr::from(([10, b, c, d], 40000)),
            SocketAddr::from(([11, b, c, d], 40000)),
            v6(1),
            v6(2),
        ]
    }
}

/// What happens around a script ([`Harness::play_wire_script_with`]).
#[derive(Debug, Clone, Default)]
pub struct WireScriptOptions {
    /// The addresses the script connects from: the first at the start, then the one a reconnect
    /// record's first payload byte chooses, modulo their count. At least one.
    pub sources: Vec<SocketAddr>,
    /// Login maintenance from the start.
    pub maintenance: bool,
    /// The record (counted from 0) before which the switches below happen.
    pub switch_at: usize,
    /// Switch login maintenance at the switch record.
    pub switch_maintenance: bool,
    /// Fill the hashing slots new sources may take from the switch record on.
    pub switch_fill_hash: bool,
    /// Put [`WIRE_SCRIPT_WORLD`] in maintenance at the switch record; its configured status
    /// comes back at the end.
    pub switch_world_maintenance: bool,
    /// At the end, wait for the hashing pool to empty and forget the ACC-003 to ACC-005 counts,
    /// lockouts and returning sources, so the next script on the server starts alike.
    pub forget_login_limits: bool,
}

/// What the server sent during a script.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WireTranscript {
    /// For each connection in order, the IDs of the frames the server sent on it.
    pub connections: Vec<Vec<u16>>,
    /// In order over every connection, the reasons of the frames that carry one:
    /// `HelloReject(Full)`, `LoginFail(RateLimited, retry_after 900)`,
    /// `CreateAccountResult(Disabled)`, `Disconnect(Kicked)`, and for `ServerList` each world's
    /// ID, status and band, as `ServerList(1 Open Low)`.
    pub answers: Vec<String>,
    /// Frames the server sent that a client cannot read: bad framing or a body that does not
    /// decode as the server message (or negotiated extension message) of its ID. Always zero
    /// for a correct server.
    pub invalid_server_frames: usize,
    /// Waits for a reply that ended without one (a dropped message).
    pub stalls: usize,
    /// Connections the server had not finished within [`CLOSE_WAIT`] of the client's close.
    pub unfinished: usize,
}

/// One server frame and its reason, or the end of the server's side.
enum Seen {
    Frame(u16, Option<String>),
    Invalid,
    Closed,
}

struct Connection {
    write: WriteHalf<DuplexStream>,
    seen: mpsc::UnboundedReceiver<Seen>,
    reader: JoinHandle<()>,
    ids: Vec<u16>,
    closed: bool,
}

impl Harness {
    /// The configuration of the wire-script server for the release folder `content`: open
    /// registration with the per-IP daily limit kept, failed-login lockouts out of reach (a
    /// script's wrong passwords would otherwise lock the seeded account for the scripts after
    /// it), and the echo extension ([`WIRE_SCRIPT_EXTENSION`]).
    pub fn wire_script_config(content: &Path, realm: &str) -> Result<ServerConfig, ConfigError> {
        let mut config = Self::config(content, realm)?;
        config.login.open_registration = true;
        config.login.account_fail_limit = u32::MAX;
        config.login.ip_fail_limit = u32::MAX;
        config
            .extensions
            .register(
                OperatorExtension::new(
                    WIRE_SCRIPT_EXTENSION,
                    ProtocolVersion { major: 1, minor: 0 },
                    |peer, frame| {
                        let _ = peer.send(frame.id(), frame.into_body());
                    },
                )
                .message(WIRE_SCRIPT_EXTENSION_ID, 0),
            )
            .map_err(|error| ConfigError::Validation(error.to_string()))?;
        Ok(config)
    }

    /// The configuration of the `hello_login_variants` server `variant`: the wire-script
    /// server's ([`Self::wire_script_config`]) with the variant's registration, ACC-004 limits
    /// and world 1, and a hashing pool of one thread and two queue slots, one of them reserved
    /// for returning sources (ACC-003, Q-1685). A full world has capacity 1; its occupant is
    /// [`Self::start_wire_script_variant`]'s.
    pub fn wire_script_variant_config(
        content: &Path,
        realm: &str,
        variant: WireVariant,
    ) -> Result<ServerConfig, ConfigError> {
        let mut config = Self::wire_script_config(content, realm)?;
        config.login.open_registration = variant.open_registration;
        if variant.low_fail_limits {
            config.login.account_fail_limit = WIRE_VARIANT_ACCOUNT_FAIL_LIMIT;
            config.login.ip_fail_limit = WIRE_VARIANT_IP_FAIL_LIMIT;
        }
        config.login.hash_threads = 1;
        config.login.hash_queue_capacity = 2;
        config.login.hash_reserved = 1;
        for world in config
            .worlds
            .iter_mut()
            .filter(|world| world.id == WIRE_SCRIPT_WORLD)
        {
            match variant.world {
                WireWorld::Open => {}
                WireWorld::Maintenance => world.status = WorldStatus::Maintenance,
                WireWorld::Full => world.capacity = 1,
                WireWorld::Locked => world.status = WorldStatus::Locked,
            }
        }
        Ok(config)
    }

    /// Starts the `hello_login_variants` server `variant` on the release folder `content`, with
    /// the seeded account ([`Self::seed_wire_script_account`]) and, when world 1 is full, its
    /// occupant, held as long as the returned server.
    pub async fn start_wire_script_variant(
        content: &Path,
        realm: &str,
        variant: WireVariant,
    ) -> Result<WireVariantServer, HarnessError> {
        let config = Self::wire_script_variant_config(content, realm, variant)
            .map_err(|error| HarnessError::Seed(error.to_string()))?;
        let harness = Self::start(config).await?;
        harness.seed_wire_script_account().await?;
        let occupants = match variant.world {
            WireWorld::Full => Some(harness.fill_world_for_test(WIRE_SCRIPT_WORLD)?),
            _ => None,
        };
        Ok(WireVariantServer {
            harness,
            _occupants: occupants,
        })
    }

    /// Changes the status of `world` while the server runs, through the function `cs-server world
    /// status` runs (SRV-031, Q-1695): the server list shows it, and new selections and world
    /// entries follow it from then on, while tickets already issued stay valid and characters
    /// already in the world stay (SES-005, SES-006, SES-001).
    pub fn set_world_status(&self, world: WorldId, status: WorldStatus) -> Result<(), HarnessError> {
        if self.server().set_world_status_for_test(world, status) {
            Ok(())
        } else {
            Err(HarnessError::NoWorld(world))
        }
    }

    /// Takes every free place in `world`, as characters admitted to its zones would, until the
    /// returned occupants drop: the world is full (SES-001 `HelloReject { full }`, SES-005).
    pub fn fill_world_for_test(&self, world: WorldId) -> Result<WorldOccupants, HarnessError> {
        self.server()
            .fill_world_for_test(world)
            .map(WorldOccupants)
            .ok_or(HarnessError::NoWorld(world))
    }

    /// Writes [`WIRE_SCRIPT_ACCOUNT`] and its character in [`WIRE_SCRIPT_WORLD`] through the
    /// storage task, as the server's own writers would.
    pub async fn seed_wire_script_account(&self) -> Result<(), HarnessError> {
        let seed = |error: &dyn std::fmt::Display| HarnessError::Seed(error.to_string());
        let store = self.storage();
        let hash =
            cs_storage::password::hash(WIRE_SCRIPT_PASSWORD, &self.server().config().login.password_hash)
                .map_err(|error| seed(&error))?;
        let account = store
            .create_account(WIRE_SCRIPT_ACCOUNT, hash)
            .map_err(|error| seed(&error))?
            .await
            .map_err(|error| seed(&error))?;
        store
            .create_character(NewCharacter {
                account_id: account.id,
                world: WIRE_SCRIPT_WORLD,
                slot: 0,
                name: WIRE_SCRIPT_ACCOUNT.to_owned(),
                nation: 1,
                race: 1,
                class: 1,
                appearance: Vec::new(),
                state: CharacterState {
                    zone: 1,
                    position: [20.0, 0.0, 4.0],
                    hp: 100,
                    mp: 50,
                    ..CharacterState::default()
                },
            })
            .map_err(|error| seed(&error))?
            .await
            .map_err(|error| seed(&error))?;
        Ok(())
    }

    /// Plays `script` (see the module documentation) against the login listener as the peer
    /// `from`, and returns what the server sent.
    pub async fn play_wire_script(
        &self,
        script: &[u8],
        from: SocketAddr,
    ) -> Result<WireTranscript, HarnessError> {
        let options = WireScriptOptions {
            sources: vec![from],
            ..WireScriptOptions::default()
        };
        self.play_wire_script_with(script, &options).await
    }

    /// Plays `script` as [`Self::play_wire_script`] does, from the sources and with the changes
    /// `options` gives. Login maintenance ends with the script, filled hashing slots are given
    /// back, and a switched world gets its configured status back.
    pub async fn play_wire_script_with(
        &self,
        script: &[u8],
        options: &WireScriptOptions,
    ) -> Result<WireTranscript, HarnessError> {
        let sources = options.sources.as_slice();
        let mut from = *sources.first().ok_or(HarnessError::NoSource)?;
        let server = self.server();
        if options.maintenance {
            server.set_login_maintenance(true);
        }
        let mut filled = None;
        let tickets = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let mut transcript = WireTranscript::default();
        let mut connection = Some(self.open_script_connection(from, &tickets)?);
        let mut rest = script;
        for index in 0..MAX_RECORDS {
            if index == options.switch_at {
                if options.switch_maintenance {
                    server.set_login_maintenance(!options.maintenance);
                }
                if options.switch_fill_hash {
                    filled = server.fill_new_source_hash_slots_for_test();
                }
                if options.switch_world_maintenance {
                    server.set_world_status_for_test(WIRE_SCRIPT_WORLD, WorldStatus::Maintenance);
                }
            }
            let Some((&tag, after_tag)) = rest.split_first() else {
                break;
            };
            let (len, after_len) = match after_tag {
                [low, high, after @ ..] => (usize::from(u16::from_le_bytes([*low, *high])), after),
                after => (after.len(), &[][..]),
            };
            let (payload, next) = after_len.split_at(len.min(after_len.len()));
            rest = next;
            let wait = tag & 4 == 0;
            match tag & 3 {
                0 => {
                    let Some(([low, high], body)) = payload.split_first_chunk::<2>() else {
                        continue;
                    };
                    let id = u16::from_le_bytes([*low, *high]);
                    let no_reply = matches!(
                        ClientMessage::decode(id, body, PROTOCOL_VERSION.minor),
                        Ok(ClientMessage::Pong(_))
                    );
                    if let Some(open) = connection.as_mut() {
                        open.frame(id, body, wait && !no_reply, &mut transcript).await;
                    }
                }
                1 => {
                    if let Some(open) = connection.as_mut() {
                        open.write(payload).await;
                    }
                }
                2 => {
                    let ticket = if payload.is_empty() {
                        tickets
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .last()
                            .cloned()
                            .unwrap_or_else(|| vec![0; 32])
                    } else {
                        payload.to_vec()
                    };
                    // Written by hand: a ticket longer than its bound is a stranger's to send.
                    let mut body = u16::try_from(ticket.len())
                        .unwrap_or(u16::MAX)
                        .to_le_bytes()
                        .to_vec();
                    body.extend_from_slice(&ticket);
                    let id = ClientMessage::Ticket(Ticket { ticket: Vec::new() }).id();
                    if let Some(open) = connection.as_mut() {
                        open.frame(id, &body, wait, &mut transcript).await;
                    }
                }
                _ => {
                    if let Some(open) = connection.take() {
                        self.finish_script_connection(open, &mut transcript).await;
                    }
                    if let Some(&choice) = payload.first()
                        && let Some(&source) = sources.get(usize::from(choice) % sources.len())
                    {
                        from = source;
                    }
                    if transcript.connections.len() < MAX_CONNECTIONS - 1 {
                        connection = Some(self.open_script_connection(from, &tickets)?);
                    }
                }
            }
        }
        if let Some(open) = connection.take() {
            self.finish_script_connection(open, &mut transcript).await;
        }
        if let Some(store) = server.tickets() {
            for ticket in tickets.lock().unwrap_or_else(PoisonError::into_inner).iter() {
                if let Ok(token) = <&[u8; 32]>::try_from(ticket.as_slice()) {
                    store.revoke(token);
                }
            }
        }
        if let Some(ops) = &server.ops
            && timeout(CLOSE_WAIT, ops.connections().wait_empty()).await.is_err()
        {
            transcript.unfinished += 1;
        }
        drop(filled);
        if options.maintenance || options.switch_maintenance {
            server.set_login_maintenance(false);
        }
        if options.switch_world_maintenance
            && let Some(world) = server
                .config()
                .worlds
                .iter()
                .find(|world| world.id == WIRE_SCRIPT_WORLD)
        {
            server.set_world_status_for_test(world.id, world.status);
        }
        if options.forget_login_limits {
            // A hash a closed connection left running still holds its slot.
            let drained = timeout(CLOSE_WAIT, async {
                while server.password_jobs_for_test() > 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await;
            if drained.is_err() {
                transcript.unfinished += 1;
            }
            server.forget_login_limits_for_test();
        }
        Ok(transcript)
    }

    fn open_script_connection(
        &self,
        from: SocketAddr,
        tickets: &Arc<Mutex<Vec<Vec<u8>>>>,
    ) -> Result<Connection, HarnessError> {
        let (read, write) = tokio::io::split(self.raw_connection(None, from)?);
        let (sender, seen) = mpsc::unbounded_channel();
        let reader = tokio::spawn(read_server(read, sender, tickets.clone()));
        Ok(Connection {
            write,
            seen,
            reader,
            ids: Vec::new(),
            closed: false,
        })
    }

    async fn finish_script_connection(&self, mut connection: Connection, transcript: &mut WireTranscript) {
        let _ = timeout(CLOSE_WAIT, connection.write.shutdown()).await;
        let drained = timeout(CLOSE_WAIT, async {
            while !connection.closed {
                connection.next(transcript).await;
            }
        })
        .await;
        if drained.is_err() {
            transcript.unfinished += 1;
        }
        connection.reader.abort();
        transcript.connections.push(connection.ids);
        // After its goodbye the server drains until the client's side closes (NET-033): let its
        // connection task see the close and let go before the script goes on, so no input
        // leaves a connection behind for the next one or for the end of a fuzzing run.
        tokio::task::yield_now().await;
    }
}

impl Connection {
    async fn write(&mut self, bytes: &[u8]) {
        if self.closed {
            return;
        }
        match timeout(CLOSE_WAIT, self.write.write_all(bytes)).await {
            Ok(Ok(())) => {}
            // The server closed its reading side, or stopped reading: nothing more gets through.
            Ok(Err(_)) | Err(_) => self.closed = true,
        }
    }

    async fn frame(&mut self, id: u16, body: &[u8], wait: bool, transcript: &mut WireTranscript) {
        let length = u32::try_from(body.len().saturating_add(3)).unwrap_or(u32::MAX);
        let mut frame = Vec::with_capacity(body.len().saturating_add(7));
        frame.extend_from_slice(&length.to_le_bytes());
        frame.push(0);
        frame.extend_from_slice(&id.to_le_bytes());
        frame.extend_from_slice(body);
        self.write(&frame).await;
        if wait && !self.closed {
            match timeout(REPLY_WAIT, self.next(transcript)).await {
                Ok(()) => {}
                Err(_) => transcript.stalls += 1,
            }
        }
    }

    /// Takes the server's next frame or its close.
    async fn next(&mut self, transcript: &mut WireTranscript) {
        match self.seen.recv().await {
            Some(Seen::Frame(id, answer)) => {
                self.ids.push(id);
                transcript.answers.extend(answer);
            }
            Some(Seen::Invalid) => {
                transcript.invalid_server_frames += 1;
                self.closed = true;
            }
            Some(Seen::Closed) | None => self.closed = true,
        }
    }
}

/// Reads the server's frames as a client does, noting each one and keeping each world ticket.
async fn read_server(
    mut read: ReadHalf<DuplexStream>,
    seen: mpsc::UnboundedSender<Seen>,
    tickets: Arc<Mutex<Vec<Vec<u8>>>>,
) {
    let mut codec = FrameReader::new(Direction::ServerToClient, DEFAULT_SERVER_FRAME_LIMIT);
    let mut buffer = vec![0; 16 * 1024];
    loop {
        let filled = match read.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(filled) => filled,
        };
        let mut bytes = buffer.get(..filled).unwrap_or_default();
        while !bytes.is_empty() {
            let frame = match codec.read(&mut bytes) {
                Ok(Some(frame)) => frame,
                Ok(None) => break,
                Err(_) => {
                    let _ = seen.send(Seen::Invalid);
                    return;
                }
            };
            let mut reason = None;
            if cs_net::is_extension_id(frame.id) {
                // The echo extension's only message, at most as long as a client may send.
                if frame.id != WIRE_SCRIPT_EXTENSION_ID {
                    let _ = seen.send(Seen::Invalid);
                    return;
                }
            } else {
                match ServerMessage::decode(frame.id, &frame.body, PROTOCOL_VERSION.minor) {
                    Ok(ServerMessage::WorldTicket(ticket)) => tickets
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(ticket.ticket),
                    Ok(message) => reason = answer(&message),
                    Err(_) => {
                        let _ = seen.send(Seen::Invalid);
                        return;
                    }
                }
            }
            let _ = seen.send(Seen::Frame(frame.id, reason));
        }
    }
    let _ = seen.send(Seen::Closed);
}

/// The reason a frame carries, as [`WireTranscript::answers`] lists it.
fn answer(message: &ServerMessage) -> Option<String> {
    Some(match message {
        ServerMessage::HelloReject(reject) => format!("HelloReject({:?})", reject.reason),
        ServerMessage::LoginFail(fail) => match fail.retry_after {
            Some(after) => format!("LoginFail({:?}, retry_after {after})", fail.reason),
            None => format!("LoginFail({:?})", fail.reason),
        },
        ServerMessage::CreateAccountResult(result) => format!("CreateAccountResult({:?})", result.result),
        ServerMessage::Disconnect(bye) => format!("Disconnect({:?})", bye.reason),
        ServerMessage::ServerList(list) => {
            let worlds: Vec<_> = list
                .worlds
                .iter()
                .map(|world| format!("{} {:?} {:?}", world.id, world.status, world.population))
                .collect();
            format!("ServerList({})", worlds.join(", "))
        }
        _ => return None,
    })
}

/// A `hello_login_variants` server ([`Harness::start_wire_script_variant`]) and, when its world
/// is full, the occupant that fills it.
#[derive(Debug)]
pub struct WireVariantServer {
    pub harness: Harness,
    _occupants: Option<WorldOccupants>,
}

/// The places [`Harness::fill_world_for_test`] took, given back on drop.
pub struct WorldOccupants(Vec<crate::zone::PopulationSlot>);

impl std::fmt::Debug for WorldOccupants {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WorldOccupants({})", self.0.len())
    }
}
