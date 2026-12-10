//! In-process unit tests on `cs_server::server::Harness` (specs/60 TST-007, Q-1545): the real
//! server, sessions, zones, storage task and protocol frames, with no socket, TLS, database
//! file, tick timer or sleep. Each test is a port of a headless acceptance test of
//! `tests/acceptance.rs` (TST-004's list: log in and enter the world, move, chat, fight, change
//! zone, log out); the originals stay there and keep running over loopback TLS.
//!
//! Run with `cargo test -p cs-server --features test-hooks --test unit_harness`. Add
//! `-- --nocapture` to print each test's time.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use cs_bot::proto::{
    ChatChannel, ChatSend, DisconnectReason, EnterWorld, EntityId, Hello, HelloRejectReason, MoveInput,
    MoveMode, Platform, Role, ServerMessage, WorldPopulation, WorldStatus,
};
use cs_bot::{Bot, BotError, LeaveAnswer, Motion, ZoneEntry};
use cs_server::config::ServerConfig;
use cs_server::server::{CombatTestCommand, CombatTestReply, Harness, HarnessError};
use cs_storage::{CharId, CharacterState, GmLevel, NewCharacter, ZoneId};
use tokio::time::timeout;

#[path = "support/synthetic_release.rs"]
mod synthetic_release;
use synthetic_release::{REALM, SyntheticRelease};

const WORLD: u16 = 1;
const PASSWORD: &str = "test account password";
/// A watchdog for a reply that never comes. No passing test waits for it.
const WATCHDOG: Duration = Duration::from_secs(20);

/// Prints the test's time when it ends (`-- --nocapture`).
struct Timed(&'static str, Instant);

impl Timed {
    fn start(name: &'static str) -> Self {
        Self(name, Instant::now())
    }
}

impl Drop for Timed {
    fn drop(&mut self) {
        eprintln!("unit_harness {}: {:?}", self.0, self.1.elapsed());
    }
}

fn config(release: &SyntheticRelease) -> ServerConfig {
    Harness::config(&release.root, REALM).unwrap()
}

fn hello(role: Role) -> Hello {
    Bot::hello_request("0.1.0", Platform::Linux, REALM, role)
}

struct Seed<'a> {
    name: &'a str,
    gm: GmLevel,
    nation: u8,
    zone: ZoneId,
    position: [f32; 3],
}

impl<'a> Seed<'a> {
    fn at(name: &'a str, zone: ZoneId, position: [f32; 3]) -> Self {
        Self {
            name,
            gm: GmLevel::Player,
            nation: 1,
            zone,
            position,
        }
    }
}

/// An account and its one character, written through the storage task as the server does.
async fn seed(harness: &Harness, seed: Seed<'_>) -> CharId {
    let store = harness.storage();
    let hash = cs_storage::password::hash(PASSWORD, &harness.server().config().login.password_hash).unwrap();
    let account = store.create_account(seed.name, hash).unwrap().await.unwrap();
    store.set_gm_level(account.id, seed.gm).unwrap().await.unwrap();
    store
        .create_character(NewCharacter {
            account_id: account.id,
            world: WORLD,
            slot: 0,
            name: seed.name.to_owned(),
            nation: seed.nation,
            race: 1,
            class: 1,
            appearance: vec![],
            state: CharacterState {
                zone: seed.zone,
                position: seed.position,
                hp: 100,
                mp: 50,
                ..CharacterState::default()
            },
        })
        .unwrap()
        .await
        .unwrap()
        .id
}

/// Log in, take a ticket and present it on the world listener: a session at character select.
async fn world_session(harness: &Harness, name: &str) -> Bot {
    let mut login = harness.connect().unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    login.login(name, PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(WORLD).await.unwrap();
    let mut bot = harness.connect_world(WORLD).unwrap();
    bot.hello(hello(Role::World)).await.unwrap().unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    bot
}

async fn enter(harness: &Harness, name: &str, character: CharId) -> (Bot, EnterWorld, ZoneEntry) {
    let mut bot = world_session(harness, name).await;
    let entered = bot.select_character(character.0).await.unwrap();
    let entry = bot.zone_ready(entered.zone).await.unwrap();
    (bot, entered, entry)
}

/// The next world message that is not a clock or social notice.
async fn next(bot: &mut Bot) -> ServerMessage {
    timeout(WATCHDOG, async {
        loop {
            let message = bot.recv_without_social_notices().await.unwrap();
            if !matches!(message, ServerMessage::ServerClock(_)) {
                return message;
            }
        }
    })
    .await
    .expect("the server sent no message")
}

async fn through<T>(bot: &mut Bot, mut accept: impl FnMut(ServerMessage) -> Option<T>) -> T {
    loop {
        if let Some(value) = accept(next(bot).await) {
            return value;
        }
    }
}

/// A round trip through the session: when the reply arrives, the session has handed every
/// earlier message of this bot to its zone, so the next tick sees them.
async fn barrier(bot: &mut Bot) {
    bot.gm_command("unit-test-barrier").unwrap();
    let result = through(bot, |message| match message {
        ServerMessage::GmResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert!(!result.ok, "{result:?}");
}

fn input(position: [f32; 3], seq: u16, mode: MoveMode, speed: Option<f32>) -> MoveInput {
    MoveInput {
        seq,
        tick: u32::MAX,
        position,
        heading: 0.0,
        mode,
        speed,
    }
}

/// Port of `t_ses_01_login_world_list_and_ticket_over_pinned_tls` and the entry half of
/// `war_023_t_msg_04_zone_rules_decode_before_zone_entered`.
#[tokio::test]
async fn tst_004_login_world_list_ticket_and_enter_world() {
    let _timed = Timed::start("login_and_enter_world");
    let release = synthetic_release::build(&[]);
    let mut config = config(&release);
    config.worlds[0].capacity = 10;
    let harness = Harness::start(config).await.unwrap();
    let id = seed(&harness, Seed::at("Player", 1, [20.0, 0.0, 4.0])).await;

    // A wrong realm is refused on the login listener (SES-002).
    let mut stranger = harness.connect().unwrap();
    let reject = stranger
        .hello(Hello {
            realm: "another-realm".into(),
            ..hello(Role::Login)
        })
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(reject.reason, HelloRejectReason::Realm);

    let mut login = harness.connect().unwrap();
    let ok = login.hello(hello(Role::Login)).await.unwrap().unwrap();
    assert_eq!(ok.content_release, 1);
    assert_eq!(ok.realm_name, REALM);
    assert_eq!(ok.release_hash.len(), 32);
    assert!(
        login
            .login("Player", "incorrect password")
            .await
            .unwrap()
            .is_err()
    );
    login.login("Player", PASSWORD).await.unwrap().unwrap();
    let list = login.server_list().await.unwrap();
    assert_eq!(list.worlds.len(), 1);
    let world = &list.worlds[0];
    assert_eq!(
        (world.id, world.status, world.population),
        (WORLD, WorldStatus::Open, WorldPopulation::Low)
    );
    let ticket = login.select_server(WORLD).await.unwrap();

    let mut bot = harness.connect_world(WORLD).unwrap();
    bot.hello(hello(Role::World)).await.unwrap().unwrap();
    let characters = bot.ticket(&ticket.ticket).await.unwrap();
    assert_eq!(characters.slots[0].as_ref().unwrap().id, id.0);
    let entered = bot.select_character(id.0).await.unwrap();
    assert_eq!((entered.zone, entered.position), (1, [20.0, 0.0, 4.0]));
    let entry = bot.zone_ready(entered.zone).await.unwrap();
    assert_eq!(entry.entered.zone, 1);
    assert_eq!(entry.rules.map(|rules| rules.zone), Some(1));
    assert!(entry.entities.is_empty());

    // The ticket is spent: a second world session with it is refused.
    let mut replay = harness.connect_world(WORLD).unwrap();
    replay.hello(hello(Role::World)).await.unwrap().unwrap();
    assert!(replay.ticket(&ticket.ticket).await.is_err());
    harness.shutdown().await.unwrap();
}

/// SES-006, Q-1658: a world with `public_host` and `public_port` sends them in its ticket instead
/// of its bind address and port, and the ticket still enters the world.
#[tokio::test]
async fn ses_006_a_world_ticket_carries_the_public_host_and_port_when_set() {
    let release = synthetic_release::build(&[]);
    let mut config = config(&release);
    config.worlds[0].public_host = Some("realm.example.org".into());
    config.worlds[0].public_port = Some(25101);
    let harness = Harness::start(config).await.unwrap();
    let id = seed(&harness, Seed::at("Player", 1, [20.0, 0.0, 4.0])).await;

    let mut login = harness.connect().unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    login.login("Player", PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(WORLD).await.unwrap();
    assert_eq!((ticket.host.as_str(), ticket.port), ("realm.example.org", 25101));

    let mut bot = harness.connect_world(WORLD).unwrap();
    bot.hello(hello(Role::World)).await.unwrap().unwrap();
    let characters = bot.ticket(&ticket.ticket).await.unwrap();
    assert_eq!(characters.slots[0].as_ref().unwrap().id, id.0);
    harness.shutdown().await.unwrap();
}

/// Logs `name` in and asks for a ticket to the world.
async fn select(harness: &Harness, name: &str) -> Result<cs_bot::proto::WorldTicket, BotError> {
    let mut login = harness.connect().unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    login.login(name, PASSWORD).await.unwrap().unwrap();
    login.select_server(WORLD).await
}

/// The world role's answer to `Hello`, then, when it is `HelloOk`, its answer to `ticket`:
/// `Ok` for the character list, or what refused the client.
async fn present(harness: &Harness, ticket: &[u8]) -> Result<(), String> {
    let mut bot = harness.connect_world(WORLD).unwrap();
    match bot.hello(hello(Role::World)).await.unwrap() {
        Err(reject) => Err(format!("HelloReject({:?})", reject.reason)),
        Ok(_) => match bot.ticket(ticket).await {
            Ok(_) => Ok(()),
            Err(error) => Err(error.to_string()),
        },
    }
}

/// What [`present`] answers when a closed world refuses the ticket's account (SES-001, Q-1695).
const CLOSED_AT_ENTRY: &str = "the connection closed with Maintenance";

/// SES-006 (Q-1693): a `locked` or `maintenance` world is closed to accounts with GM level 0:
/// their `SelectServer` gets `Disconnect { maintenance }` on the login connection and no ticket.
/// Accounts with a GM level, the lowest included, get a ticket as usual. The world's `Hello`
/// then accepts both, and the GM's ticket enters the world (SES-001, Q-1695).
#[tokio::test]
async fn ses_006_locked_and_maintenance_worlds_refuse_gm_level_0_without_a_ticket() {
    use cs_server::config::WorldStatus as Status;
    let release = synthetic_release::build(&[]);
    for (status, listed) in [
        (Status::Locked, WorldStatus::Locked),
        (Status::Maintenance, WorldStatus::Maintenance),
    ] {
        let mut config = config(&release);
        config.worlds[0].status = status;
        let harness = Harness::start(config).await.unwrap();
        seed(&harness, Seed::at("Player", 1, [20.0, 0.0, 4.0])).await;
        seed(
            &harness,
            Seed {
                gm: GmLevel::Helper,
                ..Seed::at("Helper", 1, [20.0, 0.0, 4.0])
            },
        )
        .await;

        let mut login = harness.connect().unwrap();
        login.hello(hello(Role::Login)).await.unwrap().unwrap();
        login.login("Player", PASSWORD).await.unwrap().unwrap();
        assert_eq!(login.server_list().await.unwrap().worlds[0].status, listed);
        // The first answer is the close itself: no `WorldTicket` came before it.
        assert!(
            matches!(
                login.select_server(WORLD).await,
                Err(BotError::Disconnected(DisconnectReason::Maintenance))
            ),
            "{status:?}"
        );

        let ticket = select(&harness, "Helper").await.unwrap();
        assert_eq!(present(&harness, &ticket.ticket).await, Ok(()), "{status:?}");
        harness.shutdown().await.unwrap();
    }
}

/// SES-006 (Q-1693), SES-001 (Q-1695): a ticket already issued stays valid if the world's status
/// changes before it is used. Closed to `maintenance` or `locked`, the world accepts the world
/// `Hello` and answers the ticket of an account with GM level 0 with `Disconnect { maintenance }`,
/// the ticket untouched, and once the world opens again within the ticket's life the same
/// ticket enters it. Meanwhile new selections by accounts with GM level 0 are refused.
#[tokio::test]
async fn ses_006_a_ticket_issued_before_the_world_closes_stays_valid() {
    use cs_server::config::WorldStatus as Status;
    let release = synthetic_release::build(&[]);
    let harness = Harness::start(config(&release)).await.unwrap();
    for name in ["Early", "Late", "Locked"] {
        seed(&harness, Seed::at(name, 1, [20.0, 0.0, 4.0])).await;
    }

    let early = select(&harness, "Early").await.unwrap();
    let locked = select(&harness, "Locked").await.unwrap();

    harness.set_world_status(WORLD, Status::Maintenance).unwrap();
    assert_eq!(
        present(&harness, &early.ticket).await,
        Err(CLOSED_AT_ENTRY.to_owned())
    );
    assert!(matches!(
        select(&harness, "Late").await,
        Err(BotError::Disconnected(DisconnectReason::Maintenance))
    ));

    harness.set_world_status(WORLD, Status::Open).unwrap();
    assert_eq!(present(&harness, &early.ticket).await, Ok(()));

    harness.set_world_status(WORLD, Status::Locked).unwrap();
    assert_eq!(
        present(&harness, &locked.ticket).await,
        Err(CLOSED_AT_ENTRY.to_owned())
    );
    assert!(matches!(
        select(&harness, "Late").await,
        Err(BotError::Disconnected(DisconnectReason::Maintenance))
    ));
    harness.set_world_status(WORLD, Status::Open).unwrap();
    assert_eq!(present(&harness, &locked.ticket).await, Ok(()));
    harness.shutdown().await.unwrap();
}

/// The request line `cs-server world status <world> <status>` sends (SRV-031).
fn world_status_line(world: u16, status: &str) -> String {
    format!(r#"{{"command":"world status","world":{world},"status":"{status}"}}"#)
}

/// SES-001, SRV-031 (Q-1695): with world 1 put in `maintenance` or `locked` by `cs-server world
/// status` (its request line, run as the status socket runs it), a player whose ticket was issued
/// before gets `HelloOk` on the world role and `Disconnect { maintenance }` after `Ticket`, and
/// a GM enters through a ticket taken after the change, character select and zone included.
#[tokio::test]
async fn ses_001_a_closed_world_admits_a_gm_through_its_ticket_and_refuses_a_player_after_ticket() {
    let _timed = Timed::start("closed_world_entry");
    let release = synthetic_release::build(&[]);
    for (status, listed) in [
        ("maintenance", WorldStatus::Maintenance),
        ("locked", WorldStatus::Locked),
    ] {
        let harness = Harness::start(config(&release)).await.unwrap();
        seed(&harness, Seed::at("Player", 1, [20.0, 0.0, 4.0])).await;
        let gm = seed(
            &harness,
            Seed {
                gm: GmLevel::GameMaster,
                ..Seed::at("Keeper", 1, [21.0, 0.0, 4.0])
            },
        )
        .await;
        let early = select(&harness, "Player").await.unwrap();

        let changed = harness
            .server()
            .admin_for_test(&world_status_line(WORLD, status))
            .await;
        assert_eq!(changed, Ok(format!("world 1 status {status} (was open)\n")));

        // The player: `HelloOk`, then the refusal after `Ticket`.
        let mut player = harness.connect_world(WORLD).unwrap();
        player.hello(hello(Role::World)).await.unwrap().unwrap();
        assert!(
            matches!(
                player.ticket(&early.ticket).await,
                Err(BotError::Disconnected(DisconnectReason::Maintenance))
            ),
            "{status}"
        );

        // The GM: listed closed, a ticket all the same, and in.
        let mut login = harness.connect().unwrap();
        login.hello(hello(Role::Login)).await.unwrap().unwrap();
        login.login("Keeper", PASSWORD).await.unwrap().unwrap();
        assert_eq!(login.server_list().await.unwrap().worlds[0].status, listed);
        let ticket = login.select_server(WORLD).await.unwrap();
        let mut bot = harness.connect_world(WORLD).unwrap();
        bot.hello(hello(Role::World)).await.unwrap().unwrap();
        let characters = bot.ticket(&ticket.ticket).await.unwrap();
        assert_eq!(characters.slots[0].as_ref().unwrap().id, gm.0);
        let entered = bot.select_character(gm.0).await.unwrap();
        assert_eq!(bot.zone_ready(entered.zone).await.unwrap().entered.zone, 1);
        harness.shutdown().await.unwrap();
    }
}

/// SRV-031 (Q-1695): a status change affects only new selections and entries. A character
/// already in the world, and a session already past `Ticket`, stay through `maintenance` and
/// back to `open`: the first keeps playing, the second still enters with its character.
#[tokio::test]
async fn srv_031_characters_already_in_the_world_stay_when_its_status_flips() {
    let _timed = Timed::start("status_flip_keeps_residents");
    let release = synthetic_release::build(&[]);
    let harness = Harness::start(config(&release)).await.unwrap();
    let resident = seed(&harness, Seed::at("Resident", 1, [20.0, 0.0, 4.0])).await;
    let chooser = seed(&harness, Seed::at("Chooser", 1, [22.0, 0.0, 4.0])).await;
    let (mut bot, _, _) = enter(&harness, "Resident", resident).await;
    let mut choosing = world_session(&harness, "Chooser").await;

    let admin = harness.server();
    assert_eq!(
        admin
            .admin_for_test(&world_status_line(WORLD, "maintenance"))
            .await,
        Ok("world 1 status maintenance (was open)\n".to_owned())
    );
    // Still served: a round trip through its session and zone.
    barrier(&mut bot).await;
    let entered = choosing.select_character(chooser.0).await.unwrap();
    choosing.zone_ready(entered.zone).await.unwrap();
    barrier(&mut bot).await;

    assert_eq!(
        admin.admin_for_test(&world_status_line(WORLD, "open")).await,
        Ok("world 1 status open (was maintenance)\n".to_owned())
    );
    barrier(&mut bot).await;
    barrier(&mut choosing).await;
    harness.shutdown().await.unwrap();
}

/// SRV-031 (Q-1695): `world status` for a world the server does not host, or with a status
/// other than `open`, `locked` and `maintenance`, is refused with a clear error and changes
/// nothing; a change lasts until the next start, which reads the configured status again.
#[tokio::test]
async fn srv_031_world_status_refuses_an_unknown_world_or_status_and_a_restart_reads_the_config() {
    let release = synthetic_release::build(&[]);
    let mut config = config(&release);
    config.worlds[0].status = cs_server::config::WorldStatus::Locked;
    let listed = async |harness: &Harness| {
        seed(harness, Seed::at("Lister", 1, [20.0, 0.0, 4.0])).await;
        let mut login = harness.connect().unwrap();
        login.hello(hello(Role::Login)).await.unwrap().unwrap();
        login.login("Lister", PASSWORD).await.unwrap().unwrap();
        login.server_list().await.unwrap().worlds[0].status
    };

    let harness = Harness::start(config.clone()).await.unwrap();
    let server = harness.server();
    assert_eq!(
        server.admin_for_test(&world_status_line(9, "open")).await,
        Err("unknown world 9; this server hosts world 1".to_owned())
    );
    assert_eq!(
        server.admin_for_test(&world_status_line(WORLD, "closed")).await,
        Err("invalid arguments for \"world status\"".to_owned())
    );
    assert_eq!(
        server.admin_for_test(&world_status_line(WORLD, "open")).await,
        Ok("world 1 status open (was locked)\n".to_owned())
    );
    assert_eq!(listed(&harness).await, WorldStatus::Open);
    harness.shutdown().await.unwrap();

    let restarted = Harness::start(config).await.unwrap();
    assert_eq!(listed(&restarted).await, WorldStatus::Locked);
    restarted.shutdown().await.unwrap();
}

/// SES-006, SES-001 (Q-1693): `full` is not refused at selection. A full world still gives a
/// ticket; its `Hello` refuses with `full` while it is full, and the same ticket enters once a
/// place is free, since the population can change between selection and entry.
#[tokio::test]
async fn ses_006_a_full_world_gives_a_ticket_and_its_hello_decides() {
    let release = synthetic_release::build(&[]);
    let mut config = config(&release);
    config.worlds[0].capacity = 1;
    let harness = Harness::start(config).await.unwrap();
    seed(&harness, Seed::at("Player", 1, [20.0, 0.0, 4.0])).await;
    let occupants = harness.fill_world_for_test(WORLD).unwrap();

    let ticket = select(&harness, "Player").await.unwrap();
    assert_eq!(
        present(&harness, &ticket.ticket).await,
        Err("HelloReject(Full)".to_owned())
    );
    drop(occupants);
    assert_eq!(present(&harness, &ticket.ticket).await, Ok(()));
    harness.shutdown().await.unwrap();
}

/// SES-004, Q-1666: `HelloOk.registration` is `login.open_registration` on the login role, and
/// always false on the world role.
#[tokio::test]
async fn ses_004_hello_ok_says_whether_open_registration_is_allowed() {
    let release = synthetic_release::build(&[]);
    for open in [false, true] {
        let mut config = config(&release);
        config.login.open_registration = open;
        let harness = Harness::start(config).await.unwrap();
        let mut login = harness.connect().unwrap();
        let ok = login.hello(hello(Role::Login)).await.unwrap().unwrap();
        assert_eq!(ok.registration, open, "login role, open_registration = {open}");
        let mut world = harness.connect_world(WORLD).unwrap();
        let ok = world.hello(hello(Role::World)).await.unwrap().unwrap();
        assert!(!ok.registration, "world role, open_registration = {open}");
        harness.shutdown().await.unwrap();
    }
}

/// Port of the movement relay of `t_wld_11_t_msg_05_and_08_relay_latest_movement_and_gate_emotes`.
#[tokio::test]
async fn tst_004_movement_is_relayed_to_an_observer_on_stepped_ticks() {
    let _timed = Timed::start("move");
    let release = synthetic_release::build(&[]);
    let harness = Harness::start(config(&release)).await.unwrap();
    let walker = seed(&harness, Seed::at("Walker", 1, [4.0, 0.0, 4.0])).await;
    let watcher = seed(&harness, Seed::at("Watcher", 1, [4.0, 0.0, 5.0])).await;
    let (mut viewer, _, _) = enter(&harness, "Watcher", watcher).await;
    let (mut bot, entered, _) = enter(&harness, "Walker", walker).await;
    assert!(matches!(
        next(&mut viewer).await,
        ServerMessage::EntitySpawn(spawn) if spawn.id == entered.entity
    ));

    bot.move_input(input([4.05, 0.0, 4.0], u16::MAX, MoveMode::Run, Some(4.5)))
        .unwrap();
    barrier(&mut bot).await;
    harness.tick(2).await.unwrap();
    let Motion::ObserverMove(first) = timeout(WATCHDOG, viewer.motion()).await.unwrap().unwrap() else {
        panic!("expected the relayed move");
    };
    assert_eq!(
        (first.id, first.position, first.speed),
        (entered.entity, [4.05, 0.0, 4.0], Some(4.5))
    );

    // Two reports queued before one tick coalesce to the latest.
    bot.move_input(input([4.1, 0.0, 4.0], 0, MoveMode::Run, Some(5.0)))
        .unwrap();
    bot.move_input(input([4.25, 0.0, 4.0], 1, MoveMode::Stop, None))
        .unwrap();
    barrier(&mut bot).await;
    harness.tick(2).await.unwrap();
    let Motion::ObserverMove(last) = timeout(WATCHDOG, viewer.motion()).await.unwrap().unwrap() else {
        panic!("expected the last report");
    };
    assert!(last.tick.wrapping_sub(first.tick) >= 1);
    assert_eq!(
        (last.position, last.mode, last.speed),
        ([4.25, 0.0, 4.0], MoveMode::Stop, None)
    );
    harness.shutdown().await.unwrap();
}

/// Port of the `Say` route of `t_wld_05_chat_routes_and_cleans_in_both_profiles`.
#[tokio::test]
async fn tst_004_say_reaches_the_zone_cleaned_and_not_another_zone() {
    let _timed = Timed::start("chat");
    let release = synthetic_release::build(&[
        (
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['looks', 'chat']\n",
        ),
        (
            "profile/chat.toml",
            "say_range = 0.0\nshout_scope = 'zone'\nshout_mp_percent = 67\nmax_bytes = 20\n",
        ),
    ]);
    let harness = Harness::start(config(&release)).await.unwrap();
    let speaker = seed(
        &harness,
        Seed {
            gm: GmLevel::GameMaster,
            ..Seed::at("Speaker", 1, [4.0, 0.0, 4.0])
        },
    )
    .await;
    let nearby = seed(&harness, Seed::at("Nearby", 1, [18.0, 0.0, 4.0])).await;
    let elsewhere = seed(&harness, Seed::at("Elsewhere", 2, [4.0, 0.0, 4.0])).await;
    let (mut speaker, _, _) = enter(&harness, "Speaker", speaker).await;
    let (mut nearby, _, _) = enter(&harness, "Nearby", nearby).await;
    let (mut elsewhere, _, _) = enter(&harness, "Elsewhere", elsewhere).await;

    speaker
        .send_chat(ChatSend {
            channel: ChatChannel::Say,
            to: None,
            text: "Cafe\u{301}\r\n\u{7}".to_owned(),
        })
        .unwrap();
    for bot in [&mut speaker, &mut nearby] {
        let line = through(bot, |message| match message {
            ServerMessage::ChatReceive(line) => Some(line),
            ServerMessage::ChatFail(fail) => panic!("chat failed: {fail:?}"),
            _ => None,
        })
        .await;
        assert_eq!((line.channel, line.text.as_str()), (ChatChannel::Say, "Café"));
        assert_eq!(line.from, "Speaker");
        let sender = line.sender.unwrap();
        assert_eq!((sender.nation, sender.gm), (1, true));
    }
    // Nothing of it reached the other zone: the next thing that session sees is its own barrier.
    elsewhere.gm_command("unit-test-barrier").unwrap();
    through(&mut elsewhere, |message| match message {
        ServerMessage::GmResult(_) => Some(()),
        ServerMessage::ChatReceive(line) => panic!("chat crossed zones: {line:?}"),
        _ => None,
    })
    .await;
    harness.shutdown().await.unwrap();
}

/// Port of the first strike of `t_wld_12_target_hp_push_follows_strikes_and_zero_polls`, on the
/// same profile, tables, spawns and rule script.
#[tokio::test]
async fn tst_004_one_strike_reports_the_result_and_the_target_hp() {
    let _timed = Timed::start("combat_strike");
    let release = synthetic_release::build(&[
        (
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['looks', 'interest', 'combat', 'npc', 'regen']\n",
        ),
        ("profile/interest.toml", "region_size = 8.0\nradius = 1\n"),
        (
            "profile/combat.toml",
            "radius_share = 0.5\nplayer_radius = 0.5\nreach_slack = 0.25\ntarget_hp_push = true\ntarget_hp_reply_change = \"zero\"\n",
        ),
        ("profile/npc.toml", "damage_list_size = 4\n"),
        ("profile/regen.toml", "interval = 60.0\n"),
        (
            "profile/rules/regen.luau",
            "return { regen = function() return {hp = 0, mp = 0} end }",
        ),
        (
            "profile/rules/combat.luau",
            r#"
return {
    hit_chance = function() return "normal" end,
    damage = function(attacker, target)
        return {hp = if target.template.id == 5 then 100 else 15, mp = 0,
                attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
}
"#,
        ),
        ("tables/npc_templates.toml", include_str!("zone/combat_npcs.toml")),
        ("tables/npc_combat.toml", include_str!("zone/combat_rows.toml")),
        ("zones/synthetic.cszsrv", include_str!("zone/combat_spawns.toml")),
    ]);
    let mut config = config(&release);
    config.worlds[0].simulation_seed = Some(9684);
    let harness = Harness::start(config).await.unwrap();
    let striker = seed(&harness, Seed::at("Striker", 1, [6.0, 0.0, 4.0])).await;
    let (mut bot, entered, entry) = enter(&harness, "Striker", striker).await;
    let target: EntityId = entry.npcs().find(|npc| npc.template == 6).unwrap().id;

    bot.target_hp(target).unwrap();
    let initial = through(&mut bot, |message| match message {
        ServerMessage::TargetHp(reply) => Some(reply),
        _ => None,
    })
    .await;
    assert_eq!(initial.id, target);

    let command = CombatTestCommand::Strike {
        attacker: entered.entity,
        target,
    };
    assert!(matches!(
        harness.server().test_combat(WORLD, 1, command).await,
        Some(CombatTestReply::Applied)
    ));
    let result = through(&mut bot, |message| match message {
        ServerMessage::AttackResult(result) => Some(result),
        ServerMessage::TargetHp(sample) => panic!("the HP sample came before the result: {sample:?}"),
        _ => None,
    })
    .await;
    assert_eq!(
        (result.attacker, result.target, result.damage),
        (entered.entity, target, 15)
    );
    let sample = through(&mut bot, |message| match message {
        ServerMessage::TargetHp(sample) => Some(sample),
        _ => None,
    })
    .await;
    assert_eq!(
        (sample.id, sample.hp, sample.hp_max, sample.change),
        (target, initial.hp - 15, initial.hp_max, -15)
    );
    harness.shutdown().await.unwrap();
}

const WARPS: &str = r#"
format = 1
start = { position = [4.0, 0.0, 4.0], heading = 0.0 }

[[warp]]
id = 2
trigger = { rects = [[20.25, 3.75, 21.0, 4.25]] }
to_zone = 2
to_position = [24.0, 0.875, 24.0]
"#;

/// Port of the zone change of `war_023_t_msg_04_zone_rules_decode_before_zone_entered` and
/// `t_zon_12_and_ses_04_circle_teleport_then_rect_zone_change`.
#[tokio::test]
async fn tst_004_walking_into_a_warp_changes_zone_and_saves_the_destination() {
    let _timed = Timed::start("zone_change");
    let release = synthetic_release::build(&[("zones/synthetic.cszsrv", WARPS)]);
    let harness = Harness::start(config(&release)).await.unwrap();
    let id = seed(&harness, Seed::at("Traveler", 1, [20.0, 0.0, 4.0])).await;
    let (mut bot, entered, _) = enter(&harness, "Traveler", id).await;
    assert_eq!(entered.zone, 1);

    bot.move_input(input([20.4, 0.0, 4.0], 1, MoveMode::Walk, None))
        .unwrap();
    barrier(&mut bot).await;
    harness.tick(1).await.unwrap();
    let Motion::ZoneChange(change) = timeout(WATCHDOG, bot.motion()).await.unwrap().unwrap() else {
        panic!("expected ZoneChange");
    };
    assert_eq!((change.zone, change.position), (2, [24.0, 0.875, 24.0]));
    let entry = bot.zone_ready(change.zone).await.unwrap();
    assert_eq!(entry.entered.zone, 2);
    assert_eq!(entry.rules.map(|rules| rules.zone), Some(2));

    let saved = harness
        .storage()
        .load_character(id)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.state.zone, 2);
    harness.shutdown().await.unwrap();
}

/// Port of the logout of `t_wld_02`'s capacity test and of `t_ses_03`: the session closes, the
/// observer sees the despawn, the character is saved where it stood, and it can enter again.
#[tokio::test]
async fn tst_004_logout_despawns_saves_and_allows_reentry() {
    let _timed = Timed::start("logout");
    let release = synthetic_release::build(&[]);
    let harness = Harness::start(config(&release)).await.unwrap();
    let leaver = seed(&harness, Seed::at("Leaver", 1, [4.0, 0.0, 4.0])).await;
    let stayer = seed(&harness, Seed::at("Stayer", 1, [4.0, 0.0, 5.0])).await;
    let (mut viewer, _, _) = enter(&harness, "Stayer", stayer).await;
    let (mut bot, entered, _) = enter(&harness, "Leaver", leaver).await;
    assert!(matches!(next(&mut viewer).await, ServerMessage::EntitySpawn(_)));

    bot.move_input(input([4.05, 0.0, 4.0], 0, MoveMode::Stop, None))
        .unwrap();
    barrier(&mut bot).await;
    harness.tick(1).await.unwrap();
    assert!(matches!(
        bot.logout().await.unwrap(),
        LeaveAnswer::Disconnected(DisconnectReason::Other)
    ));
    let despawn = through(&mut viewer, |message| match message {
        ServerMessage::EntityDespawn(despawn) => Some(despawn),
        _ => None,
    })
    .await;
    assert_eq!(despawn.id, entered.entity);
    assert!(matches!(bot.recv().await, Err(BotError::Closed)));

    let saved = harness
        .storage()
        .load_character(leaver)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.state.position, [4.05, 0.0, 4.0]);
    let (_again, reentered, _) = enter(&harness, "Leaver", leaver).await;
    assert_eq!(reentered.position, [4.05, 0.0, 4.0]);
    assert_ne!(reentered.entity, entered.entity);
    harness.shutdown().await.unwrap();
}

/// The doubles themselves: ticks run only when stepped, the clocks move only when advanced, a
/// chosen peer address reaches the admission limits, and shutdown saves an online character.
#[tokio::test]
async fn tst_007_harness_steps_ticks_and_clocks_and_admits_by_peer() {
    let _timed = Timed::start("harness_doubles");
    let release = synthetic_release::build(&[]);
    let mut config = config(&release);
    config.limits.max_connections_per_ip = 2;
    let harness = Harness::start(config).await.unwrap();
    assert!(harness.server().login_addr().is_some());

    // Ticks run only when stepped, in the zone that was stepped, and exactly as many as asked.
    let walker = seed(&harness, Seed::at("Walker", 1, [4.0, 0.0, 4.0])).await;
    let watcher = seed(&harness, Seed::at("Watcher", 1, [4.0, 0.0, 5.0])).await;
    let (mut viewer, _, _) = enter(&harness, "Watcher", watcher).await;
    let (mut bot, _, _) = enter(&harness, "Walker", walker).await;
    let mut seq = 0;
    let mut step = |bot: &Bot| {
        seq += 1;
        let x = 4.0 + f32::from(seq) * 0.05;
        bot.move_input(input([x, 0.0, 4.0], seq, MoveMode::Walk, None))
            .unwrap();
    };
    step(&bot);
    barrier(&mut bot).await;
    harness.tick_zone(WORLD, 2, 5).await.unwrap();
    viewer.gm_command("unit-test-barrier").unwrap();
    through(&mut viewer, |message| match message {
        ServerMessage::GmResult(_) => Some(()),
        ServerMessage::EntityMove(relay) => panic!("zone 1 ran without a step: {relay:?}"),
        _ => None,
    })
    .await;
    async fn relayed(viewer: &mut Bot) -> u32 {
        through(viewer, |message| match message {
            ServerMessage::EntityMove(relay) => Some(relay.tick),
            _ => None,
        })
        .await
    }
    harness.tick_zone(WORLD, 1, 1).await.unwrap();
    let first = relayed(&mut viewer).await;
    step(&bot);
    barrier(&mut bot).await;
    harness.tick(3).await.unwrap();
    let second = relayed(&mut viewer).await;
    assert_eq!(
        second.wrapping_sub(first),
        1,
        "the relay leaves on the first tick after the input"
    );
    step(&bot);
    barrier(&mut bot).await;
    harness.tick(1).await.unwrap();
    assert_eq!(relayed(&mut viewer).await.wrapping_sub(second), 3);
    assert!(matches!(
        harness.tick_zone(WORLD, 9, 1).await,
        Err(HarnessError::Tick {
            world: WORLD,
            zone: 9
        })
    ));
    drop((bot, viewer));

    let started = harness.storage_now();
    harness.advance(Duration::from_millis(1500)).await.unwrap();
    assert_eq!(harness.storage_now(), started + 1);
    harness.advance(Duration::from_millis(500)).await.unwrap();
    assert_eq!(harness.storage_now(), started + 2);

    // LIM-001 sees the peer the test chose: two connections for each address.
    let held = [1000, 1001].map(|port| {
        harness
            .connect_from(SocketAddr::from(([203, 0, 113, 7], port)))
            .unwrap()
    });
    assert!(matches!(
        harness.connect_from(SocketAddr::from(([203, 0, 113, 7], 1002))),
        Err(HarnessError::Bot(BotError::Connect(_)))
    ));
    let mut other = harness
        .connect_from(SocketAddr::from(([203, 0, 113, 8], 1000)))
        .unwrap();
    assert!(other.hello(hello(Role::Login)).await.unwrap().is_ok());
    assert!(matches!(harness.connect_world(7), Err(HarnessError::NoWorld(7))));
    drop(held);

    // Shutdown saves the online character and tells its client why it closed.
    let id = seed(&harness, Seed::at("Sleeper", 1, [8.0, 0.0, 8.0])).await;
    let (mut bot, _, _) = enter(&harness, "Sleeper", id).await;
    let shutdown = tokio::spawn(harness.shutdown());
    let reason = timeout(WATCHDOG, async {
        loop {
            if let Err(BotError::Disconnected(reason)) = bot.recv().await {
                return reason;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(reason, DisconnectReason::Shutdown);
    shutdown.await.unwrap().unwrap();
}
