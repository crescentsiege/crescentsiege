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
//! | 3 | close the connection, wait for the server to finish it, and open a new one from the same address |
//!
//! After a frame (tags 0 and 2) the script waits for the server's next frame or its close,
//! unless `tag & 4` is set (a pipelined frame) or the frame is a `Pong`, which has no reply.
//! At the end the connection is closed, the world tickets it was given are revoked, and the
//! script waits until the server has no connection left, so the next script starts alike.
//!
//! [`Harness::wire_script_config`] and [`Harness::seed_wire_script_account`] set up the server
//! the target and tests share: open registration, one operator extension that echoes its
//! message, and one account with a character in world 1.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use cs_proto::{
    ClientMessage, DEFAULT_SERVER_FRAME_LIMIT, Direction, FrameReader, PROTOCOL_VERSION, ProtocolVersion,
    ServerMessage, Ticket,
};
use cs_storage::{CharacterState, NewCharacter};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::{Harness, HarnessError};
use crate::config::{ConfigError, ServerConfig};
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

/// What the server sent during a script.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WireTranscript {
    /// For each connection in order, the IDs of the frames the server sent on it.
    pub connections: Vec<Vec<u16>>,
    /// Frames the server sent that a client cannot read: bad framing or a body that does not
    /// decode as the server message (or negotiated extension message) of its ID. Always zero
    /// for a correct server.
    pub invalid_server_frames: usize,
    /// Waits for a reply that ended without one (a dropped message).
    pub stalls: usize,
    /// Connections the server had not finished within [`CLOSE_WAIT`] of the client's close.
    pub unfinished: usize,
}

/// One server frame, or the end of the server's side.
enum Seen {
    Frame(u16),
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
        let tickets = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let mut transcript = WireTranscript::default();
        let mut connection = Some(self.open_script_connection(from, &tickets)?);
        let mut rest = script;
        for _ in 0..MAX_RECORDS {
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
                    if transcript.connections.len() < MAX_CONNECTIONS - 1 {
                        connection = Some(self.open_script_connection(from, &tickets)?);
                    }
                }
            }
        }
        if let Some(open) = connection.take() {
            self.finish_script_connection(open, &mut transcript).await;
        }
        if let Some(store) = self.server().tickets() {
            for ticket in tickets.lock().unwrap_or_else(PoisonError::into_inner).iter() {
                if let Ok(token) = <&[u8; 32]>::try_from(ticket.as_slice()) {
                    store.revoke(token);
                }
            }
        }
        if let Some(ops) = &self.server().ops
            && timeout(CLOSE_WAIT, ops.connections().wait_empty()).await.is_err()
        {
            transcript.unfinished += 1;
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
            Some(Seen::Frame(id)) => self.ids.push(id),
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
                    Ok(_) => {}
                    Err(_) => {
                        let _ = seen.send(Seen::Invalid);
                        return;
                    }
                }
            }
            let _ = seen.send(Seen::Frame(frame.id));
        }
    }
    let _ = seen.send(Seen::Closed);
}
