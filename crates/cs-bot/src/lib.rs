//! A headless client for scripting sessions against a real Crescent Siege server.

mod chat;
pub mod event;
pub mod ground;
pub mod load;
mod m13;
pub mod party;
pub mod random_play;
pub mod reach;
pub mod repair;
pub mod skills;
mod social;
pub mod surfaces;
pub mod walk;
mod world;

pub use world::{LeaveAnswer, Motion, ZoneEntry};

use std::collections::VecDeque;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};

use cs_net::{
    ClientConnection, ClientTls, ConnectionConfig, ConnectionHandle, Event, Inbound, LimitsPhase,
    PreDecodeDecision,
};
pub use cs_net::{ExtensionFrame, LinkDelay};
pub use cs_proto as proto;
use cs_proto::{
    ClientMessage, CreateAccount, CreateAccountResult, DisconnectReason, Hello, HelloOk, HelloReject, Login,
    LoginFail, LoginOk, PROTOCOL_VERSION, Platform, ProtocolVersion, Role, SelectServer, ServerList,
    ServerListRequest, ServerMessage, WorldTicket,
};

/// Server identity policy for the scripted client.
#[derive(Debug, Clone)]
pub struct BotTls {
    transport: ClientTls,
}

impl BotTls {
    /// Verify the leaf certificate against the realm's base64 SHA-256 SPKI pins.
    pub fn pinned(pins: &[&str]) -> Result<Self, cs_net::InvalidPin> {
        Ok(Self {
            transport: ClientTls::from_pins(pins)?,
        })
    }

    /// Use the development transport on loopback.
    #[cfg(feature = "dev-plaintext")]
    pub fn dev_plaintext() -> Self {
        Self {
            transport: ClientTls::dev_plaintext(),
        }
    }
}

pub type HelloAnswer = Result<HelloOk, HelloReject>;
pub type LoginAnswer = Result<LoginOk, LoginFail>;

#[derive(Debug, thiserror::Error)]
pub enum BotError {
    #[error(transparent)]
    Connect(#[from] cs_net::ConnectError),
    #[error("could not bind the bot's source address: {0}")]
    SourceSocket(#[from] io::Error),
    #[error("the bot's outbound queue is full")]
    QueueFull,
    #[error("the bot's outbound queue is closed")]
    OutboundClosed,
    #[error("the connection closed with {0:?}")]
    Disconnected(DisconnectReason),
    #[error("the connection is closed")]
    Closed,
    #[error("received unexpected server message {0:#06x}")]
    UnexpectedMessage(u16),
    #[error("{0:#06x} is not an operator extension message ID")]
    NotAnExtensionId(u16),
    #[error(transparent)]
    Version(#[from] cs_proto::VersionMismatch),
}

/// Step-by-step client. Use `send` and `recv` for steps without a typed helper yet.
#[derive(Debug)]
pub struct Bot {
    handle: ConnectionHandle<ClientMessage>,
    inbound: Inbound<ServerMessage>,
    /// Operator extension frames received so far (VER-007), in arrival order.
    extensions: Arc<Mutex<VecDeque<ExtensionFrame>>>,
}

impl Bot {
    pub async fn connect(addr: SocketAddr, host: &str, tls: BotTls) -> Result<Self, BotError> {
        let connection = cs_net::connect(addr, host, tls.transport).await?;
        Ok(Self::from_connection(connection))
    }

    /// Connect from a particular local IP. Pass port zero for an ephemeral source port.
    pub async fn connect_from(
        addr: SocketAddr,
        host: &str,
        tls: BotTls,
        local: SocketAddr,
    ) -> Result<Self, BotError> {
        let config = ConnectionConfig {
            local_bind: Some(local),
            ..ConnectionConfig::default()
        };
        let connection = cs_net::connect_with_config(addr, host, tls.transport, config)
            .await
            .map_err(|error| match error {
                cs_net::ConnectError::Io(error) => BotError::SourceSocket(error),
                error => BotError::Connect(error),
            })?;
        Ok(Self::from_connection(connection))
    }

    /// Connect behind a simulated link delay (TST-053): each frame, both ways, waits
    /// `delay.one_way` plus a seeded jitter, in order ([`LinkDelay`]).
    pub async fn connect_delayed(
        addr: SocketAddr,
        host: &str,
        tls: BotTls,
        delay: LinkDelay,
    ) -> Result<Self, BotError> {
        let config = ConnectionConfig {
            link_delay: Some(delay),
            ..ConnectionConfig::default()
        };
        let connection = cs_net::connect_with_config(addr, host, tls.transport, config).await?;
        Ok(Self::from_connection(connection))
    }

    /// As [`Self::over`], behind a simulated link delay (TST-053, [`LinkDelay`]).
    #[cfg(any(test, feature = "testing"))]
    pub fn over_delayed<S>(stream: S, server: SocketAddr, delay: LinkDelay) -> Result<Self, BotError>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let config = ConnectionConfig {
            link_delay: Some(delay),
            ..ConnectionConfig::default()
        };
        let connection = cs_net::testing::client_over(stream, config, server)?;
        Ok(Self::from_connection(connection))
    }

    /// A bot on any established byte stream, through the transport's testing constructors
    /// (`cs_net::testing`): no socket and no TLS, with the real frames and connection code.
    /// `server` is only reported as the connection's peer.
    #[cfg(any(test, feature = "testing"))]
    pub fn over<S>(stream: S, server: SocketAddr) -> Result<Self, BotError>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let connection = cs_net::testing::client_over(stream, ConnectionConfig::default(), server)?;
        Ok(Self::from_connection(connection))
    }

    /// A bot on an established client connection, whatever transport carries it: `cs_net::connect`,
    /// or an in-memory one from `cs_net::testing` (TST-007).
    pub fn from_connection(connection: ClientConnection) -> Self {
        let extensions = Arc::<Mutex<VecDeque<ExtensionFrame>>>::default();
        let received = extensions.clone();
        // The bot keeps every extension frame, negotiated or not, so tests can check what the
        // server sent.
        let (handle, inbound) = connection.split_with_extensions(
            None,
            Box::new(move |frame| {
                received
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push_back(frame);
                PreDecodeDecision::Accept
            }),
        );
        Self {
            handle,
            inbound,
            extensions,
        }
    }

    /// Build a handshake request with the bot's protocol version and an empty extension list.
    /// Tests can fill `Hello::extensions` before passing the request to `hello`.
    pub fn hello_request(
        client_build: impl Into<String>,
        platform: Platform,
        realm: impl Into<String>,
        role: Role,
    ) -> Hello {
        Hello {
            protocol: PROTOCOL_VERSION,
            client_build: client_build.into(),
            platform,
            realm: realm.into(),
            role,
            extensions: Vec::new(),
        }
    }

    pub async fn hello(&mut self, hello: Hello) -> Result<HelloAnswer, BotError> {
        let advertised = hello.protocol;
        self.send(ClientMessage::Hello(hello))?;
        match self.recv().await? {
            ServerMessage::HelloOk(ok) => {
                self.set_protocol_version(advertised.negotiate(ok.protocol)?);
                Ok(Ok(ok))
            }
            ServerMessage::HelloReject(reject) => Ok(Err(reject)),
            other => Err(BotError::UnexpectedMessage(other.id())),
        }
    }

    pub async fn login(&mut self, account: &str, password: &str) -> Result<LoginAnswer, BotError> {
        self.send(ClientMessage::Login(Login {
            account: account.to_owned(),
            password: password.to_owned(),
        }))?;
        match self.recv().await? {
            ServerMessage::LoginOk(ok) => {
                self.handle.set_limits_phase(LimitsPhase::AfterLogin);
                Ok(Ok(ok))
            }
            ServerMessage::LoginFail(fail) => Ok(Err(fail)),
            other => Err(BotError::UnexpectedMessage(other.id())),
        }
    }

    pub async fn create_account(
        &mut self,
        account: &str,
        password: &str,
    ) -> Result<CreateAccountResult, BotError> {
        self.send(ClientMessage::CreateAccount(CreateAccount {
            account: account.to_owned(),
            password: password.to_owned(),
        }))?;
        match self.recv().await? {
            ServerMessage::CreateAccountResult(result) => Ok(result),
            other => Err(BotError::UnexpectedMessage(other.id())),
        }
    }

    pub async fn server_list(&mut self) -> Result<ServerList, BotError> {
        self.send(ClientMessage::ServerListRequest(ServerListRequest {}))?;
        match self.recv().await? {
            ServerMessage::ServerList(list) => Ok(list),
            other => Err(BotError::UnexpectedMessage(other.id())),
        }
    }

    pub async fn select_server(&mut self, world: u16) -> Result<WorldTicket, BotError> {
        self.send(ClientMessage::SelectServer(SelectServer { world }))?;
        match self.recv().await? {
            ServerMessage::WorldTicket(ticket) => {
                self.close(DisconnectReason::Other);
                Ok(ticket)
            }
            other => Err(BotError::UnexpectedMessage(other.id())),
        }
    }

    pub fn send(&self, message: ClientMessage) -> Result<(), BotError> {
        match self.handle.try_send(message) {
            Ok(_) => Ok(()),
            Err(cs_net::TrySendError::Full(_)) => Err(BotError::QueueFull),
            Err(cs_net::TrySendError::Closed(_)) => Err(BotError::OutboundClosed),
        }
    }

    pub async fn recv(&mut self) -> Result<ServerMessage, BotError> {
        match self.inbound.recv().await {
            Some(Event::Message(message)) => Ok(message),
            Some(Event::Closed { reason }) => Err(BotError::Disconnected(reason)),
            None => Err(BotError::Closed),
        }
    }

    /// Queue an operator extension message (VER-007). The bot does not check `HelloOk`'s list, so
    /// a test can send one the server did not negotiate.
    pub fn send_extension(&self, id: u16, body: Vec<u8>) -> Result<(), BotError> {
        let frame = ExtensionFrame::new(id, body).ok_or(BotError::NotAnExtensionId(id))?;
        match self.handle.try_send_extension(frame) {
            Ok(_) => Ok(()),
            Err(cs_net::TrySendError::Full(_)) => Err(BotError::QueueFull),
            Err(cs_net::TrySendError::Closed(_)) => Err(BotError::OutboundClosed),
        }
    }

    /// Take the operator extension frames received so far. A frame the server sent before a
    /// message `recv` returned is already here.
    pub fn take_extensions(&self) -> Vec<ExtensionFrame> {
        self.extensions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect()
    }

    pub fn close(&self, reason: DisconnectReason) {
        self.handle.close_after_flush(reason);
    }

    pub fn set_protocol_version(&self, version: ProtocolVersion) {
        self.handle.set_protocol_version(version);
    }

    /// The minor version this connection encodes and decodes with since `hello`.
    pub fn protocol_minor(&self) -> u16 {
        self.handle.protocol_minor()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use cs_net::testing::{MemoryPair, memory_pair};
    use cs_proto::LoginFailReason;

    use super::*;

    /// A hand-driven server end: answers `Hello` and refuses every `Login`.
    async fn serve(incoming: cs_net::Incoming) {
        let (handle, mut inbound) = incoming.split();
        while let Some(Event::Message(message)) = inbound.recv().await {
            let reply = match message {
                ClientMessage::Hello(hello) => ServerMessage::HelloOk(HelloOk {
                    protocol: hello.protocol,
                    realm_name: hello.realm,
                    content_release: 1,
                    release_hash: vec![0; 32],
                    motd: None,
                    extensions: Vec::new(),
                    registration: false,
                }),
                ClientMessage::Login(_) => ServerMessage::LoginFail(LoginFail {
                    reason: LoginFailReason::BadCredentials,
                    until: None,
                    retry_after: None,
                }),
                other => panic!("unexpected message {:#06x}", other.id()),
            };
            handle.try_send(reply).unwrap();
        }
    }

    fn hello() -> Hello {
        Bot::hello_request("0.1.0", Platform::Linux, "synthetic-test", Role::Login)
    }

    #[tokio::test(start_paused = true)]
    async fn tst_007_bot_runs_over_an_in_memory_connection() {
        let (client, incoming) = memory_pair(MemoryPair::default()).unwrap();
        tokio::spawn(serve(incoming));
        let mut bot = Bot::from_connection(client);
        let ok = bot.hello(hello()).await.unwrap().unwrap();
        assert_eq!(ok.realm_name, "synthetic-test");
        assert_eq!(bot.protocol_minor(), PROTOCOL_VERSION.minor);
        let fail = bot.login("Nobody", "wrong password").await.unwrap().unwrap_err();
        assert_eq!(fail.reason, LoginFailReason::BadCredentials);
    }

    #[tokio::test(start_paused = true)]
    async fn tst_007_bot_runs_over_any_byte_stream() {
        let server = SocketAddr::from(([198, 51, 100, 1], 15100));
        let from = SocketAddr::from(([203, 0, 113, 9], 4242));
        let (near, far) = tokio::io::duplex(4096);
        let peer = cs_net::PeerAddresses {
            client: from,
            transport: from,
        };
        let incoming = cs_net::testing::incoming_over(far, ConnectionConfig::default(), peer).unwrap();
        tokio::spawn(serve(incoming));
        let mut bot = Bot::over(near, server).unwrap();
        assert!(bot.hello(hello()).await.unwrap().is_ok());
        bot.close(DisconnectReason::Other);
        assert!(matches!(
            bot.recv().await,
            Err(BotError::Disconnected(_) | BotError::Closed)
        ));
    }
}
