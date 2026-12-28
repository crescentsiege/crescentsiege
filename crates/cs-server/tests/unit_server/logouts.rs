//! The `logout` log line (ACC-008): one per player session, and how its connection ended
//! (engine #175, #177). Each test reads lines from a scoped subscriber, so it runs alone
//! (crate::test_process).

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use cs_bot::proto::{DisconnectReason, Role};
use cs_bot::{Bot, LeaveAnswer};
use cs_server::server::Harness;
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf, ReadHalf, WriteHalf};
use tokio::time::timeout;
use tracing::instrument::WithSubscriber;

use super::gm_commands::Audit;
use super::{Content, PASSWORD, Seed, Timed, WATCHDOG, WORLD, World, hello, paused};

const SESSION: &str = "cs_server::net::session";

/// A server whose session lines `audit` captures, configured as [`World::config`] does, then
/// `configure`.
async fn logged(audit: &Audit, configure: impl FnOnce(&mut cs_server::config::ServerConfig)) -> World {
    let release = Content::new().build();
    let config = World::config(&release, configure);
    let harness = Harness::start(config)
        .with_subscriber(audit.subscriber(SESSION))
        .await
        .unwrap();
    World {
        harness,
        _release: release,
    }
}

/// The fields of `account`'s lines with `message`.
fn of(audit: &Audit, message: &str, account: &str) -> Vec<String> {
    let name = format!("account=\"{account}\"");
    audit
        .lines(message)
        .into_iter()
        .filter(|fields| fields.split(' ').any(|field| field == name))
        .collect()
}

fn logouts(audit: &Audit, account: &str) -> Vec<String> {
    of(audit, "account logged out", account)
}

/// `account`'s logouts from the world role.
fn world_logouts(audit: &Audit, account: &str) -> Vec<String> {
    logouts(audit, account)
        .into_iter()
        .filter(|line| has(line, &["role=\"world\""]))
        .collect()
}

/// Resolves once `account`'s login session has ended after its ticket: it logs that it handed
/// the player on, or (as before #177) a logout.
async fn login_ended(audit: &Audit, account: &str) {
    timeout(WATCHDOG, async {
        while of(audit, "login session handed off to a world", account).is_empty()
            && logouts(audit, account).is_empty()
        {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the login session did not end");
}

/// Whether `line` has each of `fields`, as `key=value` words.
fn has(line: &str, fields: &[&str]) -> bool {
    fields
        .iter()
        .all(|field| line.split(' ').any(|word| word == *field))
}

/// ACC-008 (#177): a player who logs in, takes a ticket, enters the world and logs out has one
/// `login` line and one `logout` line. The login connection ends at the handoff (SES-006); the
/// player session goes on in the world, whose end is the logout. The line names the world role
/// and how the connection ended (#175): the server's own close after the logout, its
/// `Disconnect` written.
#[tokio::test]
async fn acc_008_a_login_through_the_world_to_logout_logs_one_logout() {
    let _timed = Timed::start("acc_008_one_logout");
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::acc_008_a_login_through_the_world_to_logout_logs_one_logout"
    )) {
        return;
    }
    let audit = Audit::default();
    let world = logged(&audit, |_| ()).await;
    let id = world.player(Seed::new("Leaver")).await;
    let (mut bot, _, _) = world.join("Leaver", id).await;
    assert!(matches!(
        bot.logout().await.unwrap(),
        LeaveAnswer::Disconnected(_)
    ));
    world.released("Leaver").await;

    assert_eq!(
        of(&audit, "account logged in", "Leaver").len(),
        1,
        "{}",
        audit.text()
    );
    let logouts = logouts(&audit, "Leaver");
    assert_eq!(logouts.len(), 1, "{}", audit.text());
    assert!(
        has(
            &logouts[0],
            &[
                "event=\"logout\"",
                "role=\"world\"",
                "reason=\"local_close\"",
                "goodbye=true"
            ]
        ),
        "{logouts:?}"
    );
    world.end().await;
}

/// ACC-008 (#177): a ticket taken and never used ends the player session when it expires
/// (SES-006, 30 s): one `logout`, from the login role, at the expiry and not before. On Tokio's
/// paused clock, held.
#[tokio::test]
async fn acc_008_an_unused_world_ticket_logs_the_logout_when_it_expires() {
    let _timed = Timed::start("acc_008_unused_ticket");
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::acc_008_an_unused_world_ticket_logs_the_logout_when_it_expires"
    )) {
        return;
    }
    let audit = Audit::default();
    let world = logged(&audit, |_| ()).await;
    world.player(Seed::new("Wanderer")).await;
    let mut login = world.connect().unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    login.login("Wanderer", PASSWORD).await.unwrap().unwrap();
    login.select_server(WORLD).await.unwrap();
    assert_eq!(super::closed(&mut login).await, DisconnectReason::Other);
    login_ended(&audit, "Wanderer").await;
    assert!(logouts(&audit, "Wanderer").is_empty(), "{}", audit.text());

    paused(async {
        tokio::time::advance(Duration::from_secs(29)).await;
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert!(logouts(&audit, "Wanderer").is_empty(), "{}", audit.text());
        tokio::time::advance(Duration::from_secs(2)).await;
        while logouts(&audit, "Wanderer").is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    let logouts = logouts(&audit, "Wanderer");
    assert_eq!(logouts.len(), 1, "{}", audit.text());
    assert!(
        has(&logouts[0], &["role=\"login\"", "reason=\"ticket_expired\""]),
        "{logouts:?}"
    );
    world.end().await;
}

/// ACC-008 (#177): a ticket still unused when the server stops ends its player session at the
/// shutdown: one `logout`, from the login role, before the server has stopped.
#[tokio::test]
async fn acc_008_an_unused_world_ticket_at_shutdown_logs_the_logout() {
    let _timed = Timed::start("acc_008_ticket_at_shutdown");
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::acc_008_an_unused_world_ticket_at_shutdown_logs_the_logout"
    )) {
        return;
    }
    let audit = Audit::default();
    let world = logged(&audit, |_| ()).await;
    world.player(Seed::new("Lingerer")).await;
    let mut login = world.connect().unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    login.login("Lingerer", PASSWORD).await.unwrap().unwrap();
    login.select_server(WORLD).await.unwrap();
    assert_eq!(super::closed(&mut login).await, DisconnectReason::Other);
    login_ended(&audit, "Lingerer").await;
    assert!(logouts(&audit, "Lingerer").is_empty(), "{}", audit.text());
    world.end().await;
    let logouts = logouts(&audit, "Lingerer");
    assert_eq!(logouts.len(), 1, "{}", audit.text());
    assert!(
        has(&logouts[0], &["role=\"login\"", "reason=\"shutdown\""]),
        "{logouts:?}"
    );
}

/// ACC-008 (#177): a ticket the world redeemed is no longer unused, so the login session that
/// handed the player on logs no logout of its own when the server stops: the player's one
/// `logout` stays the world's.
#[tokio::test]
async fn acc_008_a_redeemed_world_ticket_logs_no_login_logout_at_shutdown() {
    let _timed = Timed::start("acc_008_redeemed_ticket_at_shutdown");
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::acc_008_a_redeemed_world_ticket_logs_no_login_logout_at_shutdown"
    )) {
        return;
    }
    let audit = Audit::default();
    let world = logged(&audit, |_| ()).await;
    let id = world.player(Seed::new("Settler")).await;
    let (mut bot, _, _) = world.join("Settler", id).await;
    login_ended(&audit, "Settler").await;
    assert!(matches!(
        bot.logout().await.unwrap(),
        LeaveAnswer::Disconnected(_)
    ));
    world.released("Settler").await;
    world.end().await;
    let logouts = logouts(&audit, "Settler");
    assert_eq!(logouts.len(), 1, "{}", audit.text());
    assert!(has(&logouts[0], &["role=\"world\""]), "{logouts:?}");
}

type TapWriter = Arc<Mutex<WriteHalf<DuplexStream>>>;

/// A client stream whose sending side a test closes under the client: the server reads the end
/// of the stream between frames, with no `Disconnect`.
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

/// #175 (NET-033): a world client whose stream ends with no `Disconnect` (a lost link) is logged
/// out with `reason="peer_closed"`, and the server wrote no `Disconnect` of its own.
#[tokio::test]
async fn net_033_a_world_session_ended_by_the_peer_closing_logs_peer_closed() {
    let _timed = Timed::start("net_033_peer_closed");
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::net_033_a_world_session_ended_by_the_peer_closing_logs_peer_closed"
    )) {
        return;
    }
    let audit = Audit::default();
    let world = logged(&audit, |_| ()).await;
    let id = world.player(Seed::new("Dropper")).await;
    let from = SocketAddr::from(([127, 0, 0, 1], 39_001));
    let mut login = world.connect_from(from).unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    login.login("Dropper", PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(WORLD).await.unwrap();
    let (read, write) = tokio::io::split(world.raw_connection(Some(WORLD), from).unwrap());
    let write = Arc::new(Mutex::new(write));
    let tap = Tap {
        read,
        write: write.clone(),
    };
    let server = world.server().world_addr(WORLD).unwrap();
    let mut bot = Bot::from_connection(
        cs_net::testing::client_over(tap, cs_net::ConnectionConfig::default(), server).unwrap(),
    );
    bot.hello(hello(Role::World)).await.unwrap().unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    let entered = bot.select_character(id.0).await.unwrap();
    bot.zone_ready(entered.zone).await.unwrap();

    std::future::poll_fn(|cx| Pin::new(&mut *write.lock().unwrap()).poll_shutdown(cx))
        .await
        .unwrap();
    world.released("Dropper").await;
    let logouts = world_logouts(&audit, "Dropper");
    assert_eq!(logouts.len(), 1, "{}", audit.text());
    assert!(
        has(
            &logouts[0],
            &[
                "role=\"world\"",
                "reason=\"peer_closed\"",
                "disconnect=Other",
                "goodbye=false"
            ]
        ),
        "{logouts:?}"
    );
    drop(bot);
    world.end().await;
}

/// #175 (NET-032): a world client that stops reading while the server answers it fills its
/// outbound queue; past `outbound_queue_full_timeout` the transport closes it, and the logout
/// says so: `reason="queue_full"` with the `Timeout` it closes with, and `goodbye=false`, as the
/// `Disconnect` could not be written to a client that reads nothing. On Tokio's paused clock,
/// held: the test moves it past the timeout.
#[tokio::test]
async fn net_032_a_world_session_closed_for_its_full_outbound_queue_logs_queue_full() {
    let _timed = Timed::start("net_032_queue_full");
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::net_032_a_world_session_closed_for_its_full_outbound_queue_logs_queue_full"
    )) {
        return;
    }
    let audit = Audit::default();
    let world = logged(&audit, |config| {
        config.limits.rate_gm_burst = 10_000;
        config.limits.auto_block_violations = 1_000;
        config.limits.outbound_queue_full_timeout = Duration::from_secs(2);
        // The world shares the login listener, whose queue is the larger of the two.
        config.login.outbound_capacity = 8;
        config.worlds[0].outbound_capacity = 8;
    })
    .await;
    let id = world.player(Seed::new("Stalled")).await;
    let (bot, _, _) = world.join("Stalled", id).await;

    paused(async {
        // Each unknown GM command is answered with a `GmResult`. The client reads none: the
        // in-memory pipe and the client's own queue fill, then the server's queue.
        let full = || {
            world
                .server()
                .status()
                .is_some_and(|status| status.queues.outbound_max >= 8)
        };
        while !full() {
            match bot.gm_command("unit-test-unknown") {
                Ok(()) | Err(cs_bot::BotError::QueueFull) => tokio::task::yield_now().await,
                Err(error) => panic!("{error}"),
            }
        }
        // Not before the timeout.
        tokio::time::advance(Duration::from_millis(1_900)).await;
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert!(world_logouts(&audit, "Stalled").is_empty(), "{}", audit.text());
        // Past it, in steps: the close's own `Disconnect` then waits `disconnect_timeout` for a
        // stream the client does not read, and the character is saved.
        for _ in 0..200 {
            if !world_logouts(&audit, "Stalled").is_empty() {
                break;
            }
            tokio::time::advance(Duration::from_millis(50)).await;
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
        }
        world.released("Stalled").await;
    })
    .await;
    let logouts = world_logouts(&audit, "Stalled");
    assert_eq!(logouts.len(), 1, "{}", audit.text());
    assert!(
        has(
            &logouts[0],
            &[
                "role=\"world\"",
                "reason=\"queue_full\"",
                "disconnect=Timeout",
                "goodbye=false"
            ]
        ),
        "{logouts:?}"
    );
    drop(bot);
    world.end().await;
}
