//! Frames that no client codec would encode, written on a world client's own stream between the
//! frames its codec writes ([`Harness::raw_connection`]): the protocol errors of specs/32 that
//! a bot cannot send (NET-020, NET-022).

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::task::{Context, Poll};

use cs_bot::proto::{ClientMessage, DEFAULT_CLIENT_FRAME_LIMIT, Direction, FrameWriter};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf, ReadHalf, WriteHalf};

use super::*;

type TapWriter = Arc<StdMutex<WriteHalf<DuplexStream>>>;

/// A world client's stream that a test also writes raw bytes on.
struct Tap {
    read: ReadHalf<DuplexStream>,
    write: TapWriter,
}

impl AsyncRead for Tap {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().read).poll_read(cx, buf)
    }
}

impl AsyncWrite for Tap {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut *self.write.lock().unwrap()).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.write.lock().unwrap()).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.write.lock().unwrap()).poll_shutdown(cx)
    }
}

/// A character in the world whose connection also takes raw frames.
pub(super) struct Tapped {
    pub(super) bot: Bot,
    pub(super) entity: EntityId,
    writer: TapWriter,
}

impl Tapped {
    /// Log `account` in from an address of its own, take a ticket, select `character` and enter
    /// its zone over a raw in-memory connection.
    pub(super) async fn join(world: &World, account: &str, character: CharId) -> Self {
        static NEXT: AtomicU8 = AtomicU8::new(1);
        let from = SocketAddr::from(([198, 51, 100, NEXT.fetch_add(1, Ordering::Relaxed)], 1000));
        let mut login = world.connect_from(from).unwrap();
        login.hello(hello(Role::Login)).await.unwrap().unwrap();
        login.login(account, PASSWORD).await.unwrap().unwrap();
        let ticket = login.select_server(WORLD).await.unwrap();
        let (read, write) = tokio::io::split(world.raw_connection(Some(WORLD), from).unwrap());
        let writer = Arc::new(StdMutex::new(write));
        let tap = Tap {
            read,
            write: writer.clone(),
        };
        let peer = world.server().world_addr(WORLD).unwrap();
        let connection =
            cs_net::testing::client_over(tap, cs_net::ConnectionConfig::default(), peer).unwrap();
        let mut bot = Bot::from_connection(connection);
        bot.hello(hello(Role::World)).await.unwrap().unwrap();
        bot.ticket(&ticket.ticket).await.unwrap();
        let entered = bot.select_character(character.0).await.unwrap();
        bot.zone_ready(entered.zone).await.unwrap();
        Self {
            bot,
            entity: entered.entity,
            writer,
        }
    }

    /// Write one client frame of message `id` with `body`, whatever the body, while the bot
    /// writes nothing.
    pub(super) async fn inject(&self, id: u16, body: &[u8]) {
        let frame = FrameWriter::new(Direction::ClientToServer, DEFAULT_CLIENT_FRAME_LIMIT)
            .write(id, body)
            .unwrap();
        let mut bytes = frame.as_slice();
        while !bytes.is_empty() {
            let written =
                std::future::poll_fn(|cx| Pin::new(&mut *self.writer.lock().unwrap()).poll_write(cx, bytes))
                    .await
                    .unwrap();
            bytes = &bytes[written..];
        }
    }
}

/// `message`'s body with the byte at `offset` set to `value`.
pub(super) fn patched(message: &ClientMessage, offset: usize, value: u8) -> (u16, Vec<u8>) {
    let mut body = message.encode(0).unwrap();
    body[offset] = value;
    (message.id(), body)
}

/// Each of `frames` sent in the world by a character of its own (`Tapped0`, `Tapped1`, … with
/// `prefix`) closes that character's connection as a protocol error; a well-formed request on
/// the same connection beforehand was answered, so the frame and not the session closed it.
pub(super) async fn each_closes(world: &World, prefix: &str, frames: &[(u16, Vec<u8>)]) {
    for (index, (id, body)) in frames.iter().enumerate() {
        let name = format!("{prefix}{index}");
        let character = world.player(Seed::new(&name)).await;
        let mut tapped = Tapped::join(world, &name, character).await;
        zone_barrier(&mut tapped.bot, tapped.entity).await;
        tapped.inject(*id, body).await;
        assert_eq!(
            closed(&mut tapped.bot).await,
            cs_bot::proto::DisconnectReason::ProtocolError,
            "{id:#06x} {body:?}"
        );
    }
}

/// Each of `requests`, valid in the world, sent by a world session at character selection
/// (before any `EnterWorld`) closes its connection as a protocol error (MSG-003).
pub(super) async fn each_closes_before_the_world(world: &World, prefix: &str, requests: Vec<ClientMessage>) {
    for (index, request) in requests.into_iter().enumerate() {
        let name = format!("{prefix}{index}");
        world.player(Seed::new(&name)).await;
        let (mut bot, _) = world.world_session(&name).await;
        let id = request.id();
        bot.send(request).unwrap();
        assert_eq!(
            closed(&mut bot).await,
            cs_bot::proto::DisconnectReason::ProtocolError,
            "{id:#06x}"
        );
    }
}
