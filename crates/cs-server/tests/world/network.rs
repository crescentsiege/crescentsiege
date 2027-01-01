use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;

use cs_bot::{
    Bot, BotError, BotTls, LeaveAnswer,
    proto::{
        ClientMessage, CreateCharacter, CreateCharacterReason, CreationStat, DeleteCharacter,
        DeleteCharacterReason, DisconnectReason, EnterWorld, Hello, HelloRejectReason, Interact,
        LoginFailReason, Logout, MoveInput, MoveMode, ReturnToCharacterSelect, Role, ServerMessage, Ticket,
        WorldPopulation, WorldTicket, ZoneReady,
    },
};
use cs_server::server::Server;
use cs_storage::{CharId, CharacterState, NewCharacter, StatValue, WorldId};
use tokio::time::{sleep, timeout};
use tracing::instrument::WithSubscriber as _;

use super::login_network::{PASSWORD, begin, closed, connect, fixture, hello, seed};
use super::network_support::{Audit, recv_without_social_notices_or_clock};
use super::{QUIET, ReleaseOverrides, WAIT, build_synthetic_release};

const WORLD: WorldId = 1;

async fn issue(server: &Server, tls: BotTls, name: &str, world: WorldId) -> WorldTicket {
    let mut client = begin(server.login_addr().unwrap(), tls).await;
    client.login(name, PASSWORD).await.unwrap().unwrap();
    client.select_server(world).await.unwrap()
}

async fn world_hello(address: SocketAddr, tls: BotTls) -> Bot {
    let mut bot = connect(address, tls).await;
    bot.hello(Hello {
        role: Role::World,
        ..hello()
    })
    .await
    .unwrap()
    .unwrap();
    bot
}

async fn world_session(server: &Server, tls: BotTls, name: &str) -> Bot {
    let ticket = issue(server, tls.clone(), name, WORLD).await;
    let addr = server.world_addr(WORLD).unwrap();
    assert_eq!(ticket.port, addr.port());
    let mut client = world_hello(addr, tls).await;
    client.ticket(&ticket.ticket).await.unwrap();
    client
}

fn request(slot: u8, name: &str) -> CreateCharacter {
    CreateCharacter {
        slot,
        name: name.to_owned(),
        nation: 1,
        race: 1,
        class: 1,
        appearance: vec![0, 0],
        stats: Vec::new(),
    }
}

async fn create(client: &mut Bot, name: &str) -> u64 {
    let result = client.create_character(request(0, name)).await.unwrap();
    assert_eq!(result.result, CreateCharacterReason::Ok);
    result.summary.unwrap().id
}

async fn rejected_ticket(client: &mut Bot, token: &[u8], expected: DisconnectReason) {
    let result = timeout(WAIT, client.ticket(token)).await.unwrap().unwrap_err();
    assert!(
        matches!(result, BotError::Disconnected(reason) if reason == expected),
        "{result}"
    );
}

#[tokio::test]
async fn t_ses_02_dedicated_world_rejects_reused_expired_forged_wrong_address_and_wrong_world() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    config.login.ticket_lifetime = Duration::from_secs(15);
    config.worlds[0].address = "127.0.0.2".into();
    let mut another = config.worlds[0].clone();
    another.id = 2;
    another.address = "127.0.0.3".into();
    config.worlds.push(another);
    seed(&config, &["Player", "Expiring"]);
    let server = Server::start(config).await.unwrap();
    let addr = server.world_addr(WORLD).unwrap();
    assert_ne!(addr, server.login_addr().unwrap());

    let mut wrong_role = connect(addr, tls.clone()).await;
    wrong_role.send(ClientMessage::Hello(hello())).unwrap();
    closed(&mut wrong_role, DisconnectReason::ProtocolError).await;

    let mut forged = world_hello(addr, tls.clone()).await;
    rejected_ticket(&mut forged, &[0; 32], DisconnectReason::Kicked).await;
    let ticket = issue(&server, tls.clone(), "Player", WORLD).await;
    let mut wrong_world = world_hello(server.world_addr(2).unwrap(), tls.clone()).await;
    rejected_ticket(&mut wrong_world, &ticket.ticket, DisconnectReason::Kicked).await;

    let mut wrong_address = Bot::connect_from(
        addr,
        "login.synthetic.test",
        tls.clone(),
        "127.0.0.4:0".parse().unwrap(),
    )
    .await
    .unwrap();
    wrong_address
        .hello(Hello {
            role: Role::World,
            ..hello()
        })
        .await
        .unwrap()
        .unwrap();
    rejected_ticket(&mut wrong_address, &ticket.ticket, DisconnectReason::Kicked).await;

    let mut rightful = world_hello(addr, tls.clone()).await;
    let list = rightful.ticket(&ticket.ticket).await.unwrap();
    assert!(list.slots.iter().all(Option::is_none));
    let mut reused = world_hello(addr, tls.clone()).await;
    rejected_ticket(&mut reused, &ticket.ticket, DisconnectReason::Kicked).await;

    let ticket = issue(&server, tls.clone(), "Expiring", WORLD).await;
    sleep(Duration::from_secs(ticket.expires_in.into())).await;
    let mut expired = world_hello(addr, tls).await;
    rejected_ticket(&mut expired, &ticket.ticket, DisconnectReason::Kicked).await;
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_ses_02_duplicate_world_session_saves_before_a_second_entry() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player"]);
    let server = Server::start(config).await.unwrap();
    let mut older = world_session(&server, tls.clone(), "Player").await;
    let id = create(&mut older, "FirstHero").await;
    let entry = older.select_character(id).await.unwrap();
    older.zone_ready(entry.zone).await.unwrap();

    // Mark the stored snapshot stale without changing the zone's authoritative character.
    let db = rusqlite::Connection::open(&server.config().storage.path).unwrap();
    db.execute(
        "UPDATE characters SET last_saved_at = 1, pos_x = -27.0 WHERE id = ?1",
        [i64::try_from(id).unwrap()],
    )
    .unwrap();

    let account = server
        .storage()
        .get_account_by_name("Player")
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let old_session = server.sessions().unwrap().claim(account.id).await.unwrap_err();
    let mut newer = begin(server.login_addr().unwrap(), tls.clone()).await;
    assert_eq!(
        newer.login("Player", PASSWORD).await.unwrap().unwrap_err().reason,
        LoginFailReason::AlreadyOnline
    );
    closed(&mut older, DisconnectReason::DuplicateLogin).await;
    timeout(WAIT, old_session.wait_finished()).await.unwrap();
    timeout(WAIT, newer.login("Player", PASSWORD))
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    let saved = server
        .storage()
        .load_character(CharId(id))
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert!(saved.last_saved_at > 1);
    assert_eq!(saved.state.position, entry.position);
    assert_eq!(
        newer.server_list().await.unwrap().worlds[0].population,
        WorldPopulation::Low
    );
    let token = newer.select_server(WORLD).await.unwrap();
    let mut newer = world_hello(server.world_addr(WORLD).unwrap(), tls).await;
    newer.ticket(&token.ticket).await.unwrap();
    let reentered = newer.select_character(id).await.unwrap();
    assert_eq!(reentered.position, entry.position);
    assert_ne!(reentered.entity, entry.entity);
    assert!(
        newer
            .zone_ready(reentered.zone)
            .await
            .unwrap()
            .entities
            .is_empty()
    );
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_ses_03_ordered_character_checks_delete_policy_and_combat_logout() {
    let release = build_synthetic_release(ReleaseOverrides {
        blocked_name: Some("blocked"),
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name='world-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['looks', 'characters', 'logout']\n",
            ),
            ("profile/characters.toml", "slots = 3\ndelete_max_level = 2\n"),
            ("profile/logout.toml", "combat_delay = 1\n"),
        ]),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player"]);
    let server = Server::start(config).await.unwrap();
    let mut bot = world_session(&server, tls, "Player").await;
    assert_eq!(
        bot.create_character(CreateCharacter {
            class: 99,
            ..request(3, "!")
        })
        .await
        .unwrap()
        .result,
        CreateCharacterReason::NotAllowed
    );
    let id = create(&mut bot, "HeroName").await;
    for (message, expected) in [
        (
            CreateCharacter {
                class: 99,
                ..request(0, "!")
            },
            CreateCharacterReason::SlotUsed,
        ),
        (
            CreateCharacter {
                class: 99,
                ..request(1, "BlockedHero")
            },
            CreateCharacterReason::NameInvalid,
        ),
        (
            CreateCharacter {
                class: 99,
                ..request(1, "hEROnAME")
            },
            CreateCharacterReason::NameTaken,
        ),
        (
            CreateCharacter {
                class: 99,
                ..request(1, "NewName")
            },
            CreateCharacterReason::NotAllowed,
        ),
        (
            CreateCharacter {
                appearance: vec![0, 1],
                ..request(1, "NewName")
            },
            CreateCharacterReason::NotAllowed,
        ),
        (
            CreateCharacter {
                stats: vec![CreationStat { id: 1, points: 0 }],
                ..request(1, "NewName")
            },
            CreateCharacterReason::NotAllowed,
        ),
    ] {
        assert_eq!(bot.create_character(message).await.unwrap().result, expected);
    }
    assert_eq!(
        bot.delete_character(u64::MAX, "HeroName").await.unwrap().result,
        DeleteCharacterReason::NotFound
    );
    assert_eq!(
        bot.delete_character(id, "Other").await.unwrap().result,
        DeleteCharacterReason::NameMismatch
    );

    let id2 = bot
        .create_character(request(2, "SecondHero"))
        .await
        .unwrap()
        .summary
        .unwrap()
        .id;
    let mut high_level = server
        .storage()
        .load_character(CharId(id2))
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .state;
    high_level.level = 3;
    server
        .storage()
        .save_character_state(CharId(id2), high_level)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(
        bot.delete_character(id2, "SecondHero").await.unwrap().result,
        DeleteCharacterReason::LevelTooHigh
    );
    assert_eq!(
        bot.delete_character(id, "hEROnAME").await.unwrap().result,
        DeleteCharacterReason::Ok
    );
    assert_eq!(
        bot.create_character(CreateCharacter {
            class: 99,
            ..request(0, "HERONAME")
        })
        .await
        .unwrap()
        .result,
        CreateCharacterReason::NameTaken
    );

    let entry = bot.select_character(id2).await.unwrap();
    bot.zone_ready(entry.zone).await.unwrap();
    #[cfg(feature = "test-hooks")]
    {
        assert!(
            server
                .set_character_combat(WORLD, entry.zone, CharId(id2), true)
                .await
        );
        assert_logout_countdown(bot.return_to_character_select().await.unwrap(), 1);
        let LeaveAnswer::CharacterList(list) = timeout(WAIT, bot.leave_answer()).await.unwrap().unwrap()
        else {
            panic!("expected the character list after the combat delay");
        };
        assert_eq!(list.slots.len(), 3);
        assert!(list.slots[0].is_none() && list.slots[1].is_none());
        assert_eq!(list.slots[2].as_ref().unwrap().id, id2);
        let entry = bot.select_character(id2).await.unwrap();
        bot.zone_ready(entry.zone).await.unwrap();
        assert!(
            server
                .set_character_combat(WORLD, entry.zone, CharId(id2), true)
                .await
        );
        assert_logout_countdown(bot.logout().await.unwrap(), 1);
        // The zone can already have sent world updates before departure finishes.
        let reply = timeout(WAIT, async {
            loop {
                if let reply @ (Ok(ServerMessage::LogoutCountdown(_) | ServerMessage::CharacterList(_))
                | Err(_)) = bot.recv().await
                {
                    break reply;
                }
            }
        })
        .await
        .unwrap();
        assert!(
            matches!(reply, Err(BotError::Disconnected(DisconnectReason::Other))),
            "expected logout to disconnect after countdown, got {reply:?}"
        );
    }
    #[cfg(not(feature = "test-hooks"))]
    assert!(matches!(
        bot.logout().await.unwrap(),
        LeaveAnswer::Disconnected(DisconnectReason::Other)
    ));
    server.shutdown().await.unwrap();

    #[cfg(feature = "test-hooks")]
    assert_combat_logout_cancellation().await;
}

#[cfg(feature = "test-hooks")]
async fn assert_combat_logout_cancellation() {
    // Allow time for the movement and hit to reach the server under load.
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("logout", "combat_delay = 30\n")),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player"]);
    let server = Server::start(config).await.unwrap();
    let mut bot = world_session(&server, tls, "Player").await;
    let id = create(&mut bot, "CombatHero").await;
    let entry = bot.select_character(id).await.unwrap();
    bot.zone_ready(entry.zone).await.unwrap();
    let character = CharId(id);

    assert!(
        server
            .set_character_combat(WORLD, entry.zone, character, true)
            .await
    );
    assert_logout_countdown(bot.return_to_character_select().await.unwrap(), 30);
    bot.send(move_input(&entry)).unwrap();
    assert_logout_countdown(timeout(WAIT, bot.leave_answer()).await.unwrap().unwrap(), 0);

    assert_logout_countdown(bot.logout().await.unwrap(), 30);
    assert!(
        server
            .interrupt_character_logout(WORLD, entry.zone, character)
            .await
    );
    assert_logout_countdown(timeout(WAIT, bot.leave_answer()).await.unwrap().unwrap(), 0);

    // Verify a new departure can complete after the hit cancels logout.
    assert!(
        server
            .set_character_combat(WORLD, entry.zone, character, false)
            .await
    );
    assert!(matches!(
        timeout(WAIT, bot.return_to_character_select())
            .await
            .unwrap()
            .unwrap(),
        LeaveAnswer::CharacterList(_)
    ));
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[track_caller]
fn assert_logout_countdown(answer: LeaveAnswer, seconds: u16) {
    assert!(
        matches!(&answer, LeaveAnswer::Countdown(countdown) if countdown.seconds == seconds),
        "expected a {seconds}-second logout countdown, got {answer:?}"
    );
}

#[tokio::test]
async fn t_ses_05_world_states_reject_and_drop_stale_movement() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player", "Another", "Third"]);
    let server = Server::start(config).await.unwrap();
    let addr = server.world_addr(WORLD).unwrap();
    let mut before_hello = connect(addr, tls.clone()).await;
    before_hello
        .send(ClientMessage::Ticket(Ticket { ticket: vec![0; 32] }))
        .unwrap();
    closed(&mut before_hello, DisconnectReason::ProtocolError).await;
    let mut before_ticket = world_hello(addr, tls.clone()).await;
    assert!(matches!(
        before_ticket.create_character(request(0, "BeforeTicket")).await,
        Err(BotError::Disconnected(DisconnectReason::ProtocolError))
    ));

    let mut bot = world_session(&server, tls.clone(), "Player").await;
    let id = create(&mut bot, "Hero").await;
    let enter = bot.select_character(id).await.unwrap();
    bot.send(ClientMessage::ZoneReady(ZoneReady { zone: 2 })).unwrap();
    bot.zone_ready(enter.zone).await.unwrap();
    assert!(matches!(
        bot.return_to_character_select().await.unwrap(),
        LeaveAnswer::CharacterList(_)
    ));
    let before = server.stale_world_requests();
    bot.send(ClientMessage::MoveInput(MoveInput {
        seq: 1,
        tick: enter.tick,
        position: enter.position,
        heading: 0.0,
        mode: MoveMode::Run,
        speed: None,
    }))
    .unwrap();
    bot.select_character(id).await.unwrap();
    assert_eq!(server.stale_world_requests(), before + 1);
    // In `entering` an in-world request is dropped and counted too (SES-030, Q-1559); a message
    // of another phase is still a protocol error.
    bot.send(ClientMessage::Logout(Logout {})).unwrap();
    bot.send(ClientMessage::CreateCharacter(request(1, "WhileEntering")))
        .unwrap();
    closed(&mut bot, DisconnectReason::ProtocolError).await;
    assert_eq!(server.stale_world_requests(), before + 2);

    let mut before_select = world_session(&server, tls.clone(), "Another").await;
    before_select
        .send(ClientMessage::ZoneReady(ZoneReady { zone: 1 }))
        .unwrap();
    closed(&mut before_select, DisconnectReason::ProtocolError).await;
    let mut in_world = world_session(&server, tls, "Third").await;
    let id = create(&mut in_world, "OtherHero").await;
    let enter = in_world.select_character(id).await.unwrap();
    in_world.zone_ready(enter.zone).await.unwrap();
    assert!(matches!(
        in_world.create_character(request(1, "WrongState")).await,
        Err(BotError::Disconnected(DisconnectReason::ProtocolError))
    ));
    server.shutdown().await.unwrap();
}

/// SES-030 as amended by Q-1559 (engine #36): an in-world request of any range that arrives in
/// `entering`, before `ZoneEntered`, is dropped and counted, and the character then enters.
#[tokio::test]
async fn ses_030_entering_drops_world_requests_across_message_ranges() {
    use cs_bot::proto::{
        AttackStop, ClanMembersRequest, FamiliarLootFilter, FortuneAccept, FriendListRequest, MallClose,
        NpcAnswer, SaleBoardQuery, SaleKind, SpendStatPoint, StallClose, TownReturn, WarInfoRequest,
    };

    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player"]);
    let server = Server::start(config).await.unwrap();
    let mut bot = world_session(&server, tls, "Player").await;
    let id = create(&mut bot, "Hero").await;
    let requests = [
        ClientMessage::AttackStop(AttackStop {}),
        ClientMessage::Interact(Interact { target: 1 }),
        ClientMessage::SpendStatPoint(SpendStatPoint {
            seq: 1,
            stat: 1,
            points: 1,
        }),
        ClientMessage::WarInfoRequest(WarInfoRequest { war: 1 }),
        ClientMessage::ClanMembersRequest(ClanMembersRequest {}),
        ClientMessage::FriendListRequest(FriendListRequest {}),
        ClientMessage::NpcAnswer(NpcAnswer {
            token: 1,
            choice: 0,
            pick: None,
        }),
        ClientMessage::StallClose(StallClose {}),
        ClientMessage::MallClose(MallClose {}),
        ClientMessage::FamiliarLootFilter(FamiliarLootFilter {
            stackable: false,
            min_value: 0,
            enabled: false,
        }),
        ClientMessage::TownReturn(TownReturn { seq: 1 }),
        ClientMessage::FortuneAccept(FortuneAccept { seq: 1, token: 1 }),
        ClientMessage::SaleBoardQuery(SaleBoardQuery {
            seq: 1,
            kind: SaleKind::Buy,
            page: 0,
            open: true,
        }),
    ];
    let before = server.stale_world_requests();
    for (count, request) in (1..).zip(requests) {
        let enter = bot.select_character(id).await.unwrap();
        bot.send(request).unwrap();
        let entry = timeout(WAIT, bot.zone_ready(enter.zone)).await.unwrap().unwrap();
        assert_eq!(entry.entered.zone, enter.zone);
        assert_eq!(server.stale_world_requests(), before + count);
        assert!(matches!(
            bot.return_to_character_select().await.unwrap(),
            LeaveAnswer::CharacterList(_)
        ));
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn ses_021_first_load_times_out_without_joining_a_zone() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    config.worlds[0].load_timeout = Duration::from_millis(120);
    config.worlds[0].capacity = 1;
    seed(&config, &["Player", "Observer"]);
    let server = Server::start(config).await.unwrap();
    let mut bot = world_session(&server, tls.clone(), "Player").await;
    let id = create(&mut bot, "LoadingHero").await;
    let _ = bot.select_character(id).await.unwrap();
    let observer = world_session(&server, tls, "Observer").await;
    closed(&mut bot, DisconnectReason::Timeout).await;
    drop(observer);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_arch_04_empty_profile_creates_and_enters_the_zone_start() {
    let release = build_synthetic_release(ReleaseOverrides {
        omit_profile: true,
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player"]);
    let server = Server::start(config).await.unwrap();
    assert!(server.content().profile.manifest().is_none());
    for table in [
        "nations",
        "races",
        "classes",
        "creation_stats",
        "creation",
        "race_looks",
    ] {
        assert!(!server.content().tables.contains_key(table));
    }
    let mut bot = world_session(&server, tls, "Player").await;
    let id = create(&mut bot, "DefaultHero").await;
    let start = &server.content().hosted_zones[&1].data.start;
    let enter = bot.select_character(id).await.unwrap();
    assert_eq!(enter.zone, 1);
    assert_eq!(
        [enter.position[0], enter.position[2]],
        [start.position[0], start.position[2]]
    );
    assert_eq!(enter.position[1], 0.0);
    assert_eq!(enter.heading, start.heading);
    assert_eq!(enter.self_state.hp, 100);
    assert_eq!(enter.self_state.mp, 50);
    assert!(enter.self_state.stats.is_empty());

    let zone = bot.zone_ready(enter.zone).await.unwrap();
    assert_eq!(zone.entered.zone, 1);
    assert!(zone.time.is_some());
    assert!(zone.stats.unwrap().stats.is_empty());
    assert!(zone.entities.is_empty());
    server.shutdown().await.unwrap();
}

fn creation_profile() -> ReleaseOverrides<'static> {
    ReleaseOverrides {
        profile_values: Some((
            "characters",
            r#"
slots = 5
start = [{ nation = 1, zone = 2, position = [11.5, 14.5] }, { nation = 2, zone = 2 }]
"#,
        )),
        extra_files: BTreeMap::from([
            // The names of the creation tables below (GST-110).
            (
                "strings/en/nation.toml",
                "'nation.one' = 'One'\n'nation.two' = 'Two'\n'nation.three' = 'Three'",
            ),
            (
                "strings/en/race.toml",
                "'race.one' = 'One'\n'race.two' = 'Two'\n'race.three' = 'Three'",
            ),
            (
                "strings/en/class.toml",
                "'class.one' = 'One'\n'class.two' = 'Two'",
            ),
            (
                "strings/en/stat.toml",
                "'stat.power' = 'Power'\n'stat.focus' = 'Focus'",
            ),
            (
                "tables/nations.toml",
                r#"
[[row]]
id = 1
name = "nation.one"
[[row]]
id = 2
name = "nation.two"
[[row]]
id = 3
name = "nation.three"
"#,
            ),
            (
                "tables/races.toml",
                r#"
[[row]]
id = 1
nation = 1
name = "race.one"
default_class = 1
looks = 0
face_count = 2
hair_count = 2
[[row]]
id = 2
nation = 2
name = "race.two"
default_class = 1
looks = 0
[[row]]
id = 3
nation = 3
name = "race.three"
default_class = 2
looks = 0
"#,
            ),
            (
                "tables/classes.toml",
                r#"
[[row]]
id = 1
name = "class.one"
create_slot = 1
favoured = [1]
[[row]]
id = 2
name = "class.two"
create_slot = 2
favoured = [1]
"#,
            ),
            (
                "tables/creation_stats.toml",
                r#"
[[row]]
id = 1
name = "stat.power"
ui_key = "power"
order = 0
[[row]]
id = 4
name = "stat.focus"
ui_key = "focus"
order = 1
"#,
            ),
            (
                "tables/creation_stat_limits.toml",
                r#"
[[row]]
id = 1
min_points = 1
max_points = 2
"#,
            ),
            (
                "tables/creation.toml",
                r#"
[[row]]
id = 1
race = 1
class = 1
base = [5, 8]
points = 3
right_hand = 0
left_hand = 0
parts = []
[[row]]
id = 2
race = 2
class = 1
base = [6, 8]
points = 3
right_hand = 0
left_hand = 0
parts = []
[[row]]
id = 3
race = 3
class = 2
base = [7, 8]
points = 3
right_hand = 0
left_hand = 0
parts = []
"#,
            ),
            (
                "tables/stats.toml",
                r#"
[[row]]
id = 1
key = "power"
bonus = 3
[[row]]
id = 3
key = "power_bonus"
[[row]]
id = 4
key = "focus"
[[row]]
id = 9
key = "attack"
"#,
            ),
        ]),
        ..Default::default()
    }
}

#[tokio::test]
async fn q_1126_creation_profile_can_keep_preview_equipment_out_of_inventory() {
    for mode in ["creation", "none"] {
        let mut fixture_data = creation_profile();
        let creation = fixture_data.extra_files["tables/creation.toml"].replacen(
            "right_hand = 0",
            "right_hand = 1001",
            1,
        );
        let characters = format!(
            "{}\nstart_equipment = {mode:?}",
            fixture_data.profile_values.unwrap().1
        );
        fixture_data.extra_files.insert("tables/creation.toml", &creation);
        fixture_data.profile_values = Some(("characters", &characters));
        let release = build_synthetic_release(fixture_data);
        let (_work, _, config, tls) = fixture(&release);
        seed(&config, &["Player"]);
        let server = Server::start(config).await.unwrap();
        let mut bot = world_session(&server, tls, "Player").await;
        let result = bot
            .create_character(CreateCharacter {
                stats: vec![
                    CreationStat { id: 1, points: 2 },
                    CreationStat { id: 4, points: 1 },
                ],
                ..request(0, "Starter")
            })
            .await
            .unwrap();
        assert_eq!(result.result, CreateCharacterReason::Ok);
        let id = result.summary.unwrap().id;
        bot.select_character(id).await.unwrap();
        let snapshot = bot.zone_ready(2).await.unwrap().inventory.unwrap();
        let numbers: Vec<_> = snapshot.slots.iter().map(|slot| slot.inst.item).collect();
        assert_eq!(numbers, if mode == "none" { vec![] } else { vec![1001] });
        server.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn t_cha_01_and_03_creation_tables_stats_ids_and_placement_fallbacks() {
    let release = build_synthetic_release(creation_profile());
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player"]);
    let server = Server::start(config).await.unwrap();
    let mut bot = world_session(&server, tls, "Player").await;

    let mut chosen = Vec::new();
    for (slot, (nation, race, class)) in [(1, 1, 1), (2, 2, 1), (3, 3, 2)].into_iter().enumerate() {
        let result = bot
            .create_character(CreateCharacter {
                nation,
                race,
                class,
                stats: vec![
                    CreationStat { id: 4, points: 1 },
                    CreationStat { id: 1, points: 2 },
                ],
                ..request(slot as u8, &format!("Nation{nation}"))
            })
            .await
            .unwrap();
        assert_eq!(result.result, CreateCharacterReason::Ok, "{nation}");
        let id = result.summary.unwrap().id;
        let character = server
            .storage()
            .load_character(CharId(id))
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        assert_eq!((character.state.level, character.state.zone), (1, 0));
        let mut state = character.state;
        state.stats.push(StatValue { id: 3, value: 11 });
        state.stats.push(StatValue { id: 777, value: 99 });
        server
            .storage()
            .save_character_state(CharId(id), state)
            .unwrap()
            .await
            .unwrap();
        chosen.push(id);
    }
    for request in [
        CreateCharacter {
            class: 2,
            stats: vec![
                CreationStat { id: 1, points: 2 },
                CreationStat { id: 4, points: 1 },
            ],
            ..request(3, "BadPair")
        },
        CreateCharacter {
            nation: 2,
            stats: vec![
                CreationStat { id: 1, points: 2 },
                CreationStat { id: 4, points: 1 },
            ],
            ..request(3, "BadNation")
        },
        CreateCharacter {
            stats: vec![
                CreationStat { id: 1, points: 3 },
                CreationStat { id: 4, points: 0 },
            ],
            ..request(3, "BadLimits")
        },
        CreateCharacter {
            stats: vec![
                CreationStat { id: 1, points: 2 },
                CreationStat { id: 1, points: 1 },
            ],
            ..request(3, "BadIds")
        },
    ] {
        assert_eq!(
            bot.create_character(request).await.unwrap().result,
            CreateCharacterReason::NotAllowed
        );
    }

    let expected = [
        (2, [11.5, 0.0, 14.5]),
        (2, [16.0, 0.0, 16.0]),
        (1, [7.0, 0.0, 7.0]),
    ];
    for (index, (&id, (zone, position))) in chosen.iter().zip(expected).enumerate() {
        let enter = bot.select_character(id).await.unwrap();
        assert_eq!((enter.zone, enter.position, enter.heading), (zone, position, 0.0));
        assert_eq!(enter.self_state.hp_max, 100);
        let values = |stats: &[cs_bot::proto::StatValue]| {
            stats.iter().map(|row| (row.id, row.value)).collect::<Vec<_>>()
        };
        let stats = vec![(1, 7 + index as i32), (3, 11), (4, 9), (9, 12)];
        assert_eq!(values(&enter.self_state.stats), stats);
        let started = bot.zone_ready(enter.zone).await.unwrap();
        assert_eq!(values(&started.stats.unwrap().stats), stats);
        assert!(matches!(
            bot.return_to_character_select().await.unwrap(),
            LeaveAnswer::CharacterList(_)
        ));
    }

    for (&id, invalid_zone, position, (expected_zone, expected_place)) in [
        (&chosen[0], 65000, [1.0, 3.0, 1.0], expected[0]),
        (&chosen[1], 2, [2000.0, 0.0, 2000.0], expected[1]),
    ] {
        server
            .storage()
            .move_character(CharId(id), invalid_zone, position, 1.8)
            .unwrap()
            .await
            .unwrap();
        let enter = bot.select_character(id).await.unwrap();
        assert_eq!(
            (enter.zone, enter.position, enter.heading),
            (expected_zone, expected_place, 0.0)
        );
        let saved = server
            .storage()
            .load_character(CharId(id))
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (saved.state.zone, saved.state.position),
            (expected_zone, expected_place)
        );
        bot.zone_ready(enter.zone).await.unwrap();
        assert!(matches!(
            bot.return_to_character_select().await.unwrap(),
            LeaveAnswer::CharacterList(_)
        ));
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn zone_admission_publishes_population_snapshots_and_periodic_saves() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    config.worlds[0].capacity = 3;
    config.worlds[0].save_interval = Duration::from_millis(100);
    let mut maintenance = config.worlds[0].clone();
    maintenance.id = 2;
    maintenance.address = "127.0.0.2".into();
    maintenance.status = cs_server::config::WorldStatus::Maintenance;
    config.worlds.push(maintenance);
    seed(&config, &["First", "Second", "Observer", "Third"]);
    let server = Server::start(config).await.unwrap();
    // SES-001 (Q-1695): a world in maintenance accepts the world `Hello` and decides after
    // `Ticket`.
    let mut unavailable = connect(server.world_addr(2).unwrap(), tls.clone()).await;
    unavailable
        .hello(Hello {
            role: Role::World,
            ..hello()
        })
        .await
        .unwrap()
        .unwrap();
    drop(unavailable);
    let mut first = world_session(&server, tls.clone(), "First").await;
    let first_id = create(&mut first, "FirstHero").await;
    let enter = first.select_character(first_id).await.unwrap();
    first.zone_ready(enter.zone).await.unwrap();

    let mut second = world_session(&server, tls.clone(), "Second").await;
    let second_id = create(&mut second, "SecondHero").await;
    let second_enter = second.select_character(second_id).await.unwrap();
    let snapshot = second.zone_ready(second_enter.zone).await.unwrap();
    assert_eq!(snapshot.entities.len(), 1);
    assert_eq!(snapshot.entities[0].id, enter.entity);
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut first).await.unwrap(), ServerMessage::EntitySpawn(spawn) if spawn.id == second_enter.entity)
    );

    let mut observer = begin(server.login_addr().unwrap(), tls.clone()).await;
    observer.login("Observer", PASSWORD).await.unwrap().unwrap();
    assert_eq!(
        observer.server_list().await.unwrap().worlds[0].population,
        WorldPopulation::High
    );

    let mut third = world_session(&server, tls.clone(), "Third").await;
    let third_id = create(&mut third, "ThirdHero").await;
    let third_enter = third.select_character(third_id).await.unwrap();
    assert_eq!(
        third.zone_ready(third_enter.zone).await.unwrap().entities.len(),
        2
    );
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut first).await.unwrap(), ServerMessage::EntitySpawn(spawn) if spawn.id == third_enter.entity)
    );
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut second).await.unwrap(), ServerMessage::EntitySpawn(spawn) if spawn.id == third_enter.entity)
    );
    assert_eq!(
        observer.server_list().await.unwrap().worlds[0].population,
        WorldPopulation::Full
    );
    let mut at_capacity = connect(server.world_addr(WORLD).unwrap(), tls).await;
    assert_eq!(
        at_capacity
            .hello(Hello {
                role: Role::World,
                ..hello()
            })
            .await
            .unwrap()
            .unwrap_err()
            .reason,
        HelloRejectReason::Full
    );
    assert!(matches!(
        third.logout().await.unwrap(),
        LeaveAnswer::Disconnected(DisconnectReason::Other)
    ));
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut first).await.unwrap(), ServerMessage::EntityDespawn(despawn) if despawn.id == third_enter.entity)
    );
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut second).await.unwrap(), ServerMessage::EntityDespawn(despawn) if despawn.id == third_enter.entity)
    );
    let db = rusqlite::Connection::open(&server.config().storage.path).unwrap();
    db.execute(
        "UPDATE characters SET last_saved_at = 1 WHERE id = ?1",
        [i64::try_from(first_id).unwrap()],
    )
    .unwrap();
    timeout(WAIT, async {
        loop {
            let row = server
                .storage()
                .load_character(CharId(first_id))
                .unwrap()
                .await
                .unwrap()
                .unwrap();
            if row.last_saved_at > 1 {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    assert!(matches!(
        second.logout().await.unwrap(),
        LeaveAnswer::Disconnected(DisconnectReason::Other)
    ));
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut first).await.unwrap(), ServerMessage::EntityDespawn(despawn) if despawn.id == second_enter.entity)
    );
    assert_eq!(
        observer.server_list().await.unwrap().worlds[0].population,
        WorldPopulation::Medium
    );
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn ses_014_rejects_foreign_sealed_deleted_and_banned_selections() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player", "Owner"]);
    let server = Server::start(config).await.unwrap();
    let db = rusqlite::Connection::open(&server.config().storage.path).unwrap();
    let mut ids = Vec::new();
    for (name, account, slot) in [
        ("Foreign", "Owner", 0),
        ("Sealed", "Player", 1),
        ("Deleted", "Player", 2),
    ] {
        let account_id = server
            .storage()
            .get_account_by_name(account)
            .unwrap()
            .await
            .unwrap()
            .unwrap()
            .id;
        let row = server
            .storage()
            .create_character(NewCharacter {
                account_id,
                world: WORLD,
                slot,
                name: name.into(),
                nation: 1,
                race: 1,
                class: 1,
                appearance: vec![0, 0],
                state: CharacterState::default(),
            })
            .unwrap()
            .await
            .unwrap();
        ids.push(row.id.0);
    }
    db.execute(
        "UPDATE characters SET account_id = NULL, slot = NULL WHERE id = ?1",
        [i64::try_from(ids[1]).unwrap()],
    )
    .unwrap();
    server
        .storage()
        .delete_character(CharId(ids[2]))
        .unwrap()
        .await
        .unwrap();
    for &id in &ids {
        let ticket = issue(&server, tls.clone(), "Player", WORLD).await;
        let mut bot = world_hello(server.world_addr(WORLD).unwrap(), tls.clone()).await;
        let list = bot.ticket(&ticket.ticket).await.unwrap();
        assert!(list.slots.iter().all(Option::is_none));
        if id == ids[1] {
            assert_eq!(
                bot.create_character(CreateCharacter {
                    class: 99,
                    ..request(0, "SEALED")
                })
                .await
                .unwrap()
                .result,
                CreateCharacterReason::NameTaken
            );
        }
        assert!(matches!(
            bot.select_character(id).await,
            Err(BotError::Disconnected(DisconnectReason::Other))
        ));
        // Wait for transport cleanup before using the login role again.
        let account = server
            .storage()
            .get_account_by_name("Player")
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        let sessions = server.sessions().unwrap();
        if let Err(active) = sessions.claim(account.id).await {
            active.wait_finished().await;
        }
    }
    let mut bot = world_session(&server, tls, "Player").await;
    let id = create(&mut bot, "BeforeBan").await;
    let account = server
        .storage()
        .load_character(CharId(id))
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .account_id
        .unwrap();
    // A direct storage write leaves the broadcast path out of this select-time check.
    server
        .storage()
        .ban_account(account, None, None)
        .unwrap()
        .await
        .unwrap();
    assert!(matches!(
        bot.select_character(id).await,
        Err(BotError::Disconnected(DisconnectReason::Banned))
    ));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn srv_011_save_retry_keeps_the_character_online_until_storage_recovers() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::srv_011_save_retry_keeps_the_character_online_until_storage_recovers"
    )) {
        return;
    }
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    config.worlds[0].capacity = 1;
    config.storage.busy_timeout = Duration::from_millis(30);
    config.storage.task.initial_retry_backoff = Duration::from_millis(30);
    config.storage.task.max_retry_backoff = Duration::from_millis(50);
    seed(&config, &["Player", "Observer"]);
    let audit = Audit::default();
    let server = Server::start(config)
        .with_subscriber(audit.subscriber("cs_server::world::session"))
        .await
        .unwrap();
    let mut bot = world_session(&server, tls.clone(), "Player").await;
    let id = create(&mut bot, "RetryHero").await;
    let entry = bot.select_character(id).await.unwrap();
    bot.zone_ready(entry.zone).await.unwrap();
    let mut observer = begin(server.login_addr().unwrap(), tls).await;
    observer.login("Observer", PASSWORD).await.unwrap().unwrap();
    let db = rusqlite::Connection::open(&server.config().storage.path).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    bot.send(ClientMessage::ReturnToCharacterSelect(
        cs_bot::proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
    audit.wait_for("retrying departure save").await;
    assert!(timeout(QUIET, bot.recv_without_social_notices()).await.is_err());
    assert_eq!(
        observer.server_list().await.unwrap().worlds[0].population,
        WorldPopulation::Full
    );
    db.execute_batch("ROLLBACK").unwrap();
    assert!(matches!(
        timeout(WAIT, bot.leave_answer()).await.unwrap().unwrap(),
        LeaveAnswer::CharacterList(_)
    ));
    assert_eq!(
        observer.server_list().await.unwrap().worlds[0].population,
        WorldPopulation::Low
    );
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn name_availability_storage_error_refuses_creation_without_disconnect() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player"]);
    let server = Server::start(config).await.unwrap();
    let mut bot = world_session(&server, tls, "Player").await;
    let db = rusqlite::Connection::open(&server.config().storage.path).unwrap();
    db.execute_batch("ALTER TABLE character_name_holds RENAME TO unavailable_holds")
        .unwrap();
    let failure = bot.create_character(request(0, "RetryHero")).await.unwrap();
    assert_eq!(failure.result, CreateCharacterReason::NotAllowed);
    assert!(failure.summary.is_none());
    db.execute_batch("ALTER TABLE unavailable_holds RENAME TO character_name_holds")
        .unwrap();
    assert_ne!(create(&mut bot, "RetryHero").await, 0);
    server.shutdown().await.unwrap();
}

fn script_release(script: &'static str) -> super::BuiltRelease {
    build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name='world-rules'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['looks']\n",
            ),
            ("profile/rules/derive_stats.luau", script),
        ]),
        ..Default::default()
    })
}

#[tokio::test]
async fn cha_002_packaged_derive_stats_controls_created_and_entered_vitals() {
    let release = script_release(
        r#"
return { derive_stats = function(c)
    return { hp_max = 7 * c.level + 170, mp_max = 25,
             attack_interval = 1.5, attack_reach = 2, values = {} }
end }
"#,
    );
    let (_work, path, _, tls) = fixture(&release);
    let mut settings = std::fs::read_to_string(&path).unwrap();
    settings.push_str("\n[script]\ntime_limit_ms = 100\n");
    std::fs::write(&path, settings).unwrap();
    let config = cs_server::config::ServerConfig::load(Some(&path), &[]).unwrap();
    assert_eq!(config.content.script.time_limit_ms, 100);
    let cli = super::cmd_with_clean_env()
        .args(["check-content", "--config"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(cli.status.success(), "{}", String::from_utf8_lossy(&cli.stdout));
    seed(&config, &["Player"]);
    let server = Server::start(config).await.unwrap();
    let mut bot = world_session(&server, tls, "Player").await;
    let id = create(&mut bot, "ScriptHero").await;
    let saved = server
        .storage()
        .load_character(CharId(id))
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!((saved.state.hp, saved.state.mp), (177, 25));
    let entered = bot.select_character(id).await.unwrap();
    assert_eq!((entered.self_state.hp, entered.self_state.hp_max), (177, 177));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn arch_055_unknown_rule_refused_by_startup_and_check_content_with_its_filename() {
    let release = script_release("return { unknown_rule = function() return 1 end }");
    let (_work, path, config, _) = fixture(&release);
    let startup = Server::start(config).await.unwrap_err().to_string();
    let cli = super::cmd_with_clean_env()
        .args(["check-content", "--config"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(!cli.status.success());
    let checked = String::from_utf8(cli.stdout).unwrap();
    for detail in [&startup, &checked] {
        assert!(detail.contains("profile/rules/derive_stats.luau"), "{detail}");
        assert!(detail.contains("unknown_rule"), "{detail}");
    }
}

fn move_input(entry: &EnterWorld) -> ClientMessage {
    ClientMessage::MoveInput(MoveInput {
        seq: 1,
        tick: entry.tick,
        position: entry.position,
        heading: entry.heading,
        mode: MoveMode::Walk,
        speed: None,
    })
}

pub(super) async fn await_stale_count(server: &Server, expected: u64) {
    timeout(WAIT, async {
        while server.stale_world_requests() < expected {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ses_030_stale_input_is_counted_during_logout_and_return_save() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    config.storage.busy_timeout = Duration::from_millis(50);
    config.worlds[0].save_retry.initial = Duration::from_millis(30);
    seed(&config, &["Player", "Returner"]);
    let server = Server::start(config).await.unwrap();
    for (account, name, returning) in [("Player", "LogoutHero", false), ("Returner", "ReturnHero", true)] {
        let mut bot = world_session(&server, tls.clone(), account).await;
        let id = create(&mut bot, name).await;
        let entry = bot.select_character(id).await.unwrap();
        bot.zone_ready(entry.zone).await.unwrap();
        let db = rusqlite::Connection::open(&server.config().storage.path).unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        let before = server.stale_world_requests();
        bot.send(if returning {
            ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {})
        } else {
            ClientMessage::Logout(Logout {})
        })
        .unwrap();
        bot.send(move_input(&entry)).unwrap();
        bot.send(ClientMessage::Interact(Interact { target: entry.entity }))
            .unwrap();
        await_stale_count(&server, before + 2).await;
        assert_eq!(server.stale_world_requests(), before + 2);
        if returning {
            bot.send(ClientMessage::DeleteCharacter(DeleteCharacter {
                id,
                confirm_name: name.into(),
            }))
            .unwrap();
            let reply = timeout(WAIT, bot.recv_without_social_notices())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(
                reply,
                ServerMessage::DeleteCharacterResult(result)
                    if result.result == DeleteCharacterReason::NotAllowed
            ));
        }
        db.execute_batch("ROLLBACK").unwrap();
        let reply = timeout(WAIT, bot.leave_answer()).await.unwrap().unwrap();
        if returning {
            assert!(matches!(reply, LeaveAnswer::CharacterList(_)));
        } else {
            assert!(matches!(
                reply,
                LeaveAnswer::Disconnected(DisconnectReason::Other)
            ));
        }
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn srv_011_deterministic_final_save_error_releases_the_lease() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::srv_011_deterministic_final_save_error_releases_the_lease"
    )) {
        return;
    }
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    config.worlds[0].capacity = 1;
    config.worlds[0].save_retry.initial = Duration::from_secs(2);
    seed(&config, &["Player"]);
    let audit = Audit::default();
    let server = Server::start(config)
        .with_subscriber(audit.subscriber("cs_server::world::session"))
        .await
        .unwrap();
    let mut bot = world_session(&server, tls.clone(), "Player").await;
    let id = create(&mut bot, "ErrorHero").await;
    let entry = bot.select_character(id).await.unwrap();
    bot.zone_ready(entry.zone).await.unwrap();
    let account = server
        .storage()
        .get_account_by_name("Player")
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let lease = server.sessions().unwrap().claim(account.id).await.unwrap_err();
    let db = rusqlite::Connection::open(&server.config().storage.path).unwrap();
    db.execute_batch("CREATE TRIGGER fail_save BEFORE UPDATE ON characters BEGIN SELECT RAISE(ABORT, 'test save rejected'); END").unwrap();
    bot.close(DisconnectReason::Other);
    timeout(WAIT, lease.wait_finished()).await.unwrap();
    assert!(audit.contains("departure save failed permanently"));
    assert!(!audit.contains("retrying departure save"));
    let peer = world_hello(server.world_addr(WORLD).unwrap(), tls).await;
    peer.close(DisconnectReason::Other);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn srv_011_final_save_budget_bounds_shutdown_during_busy_storage() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    config.storage.busy_timeout = Duration::from_millis(25);
    config.storage.task.max_write_retries = 0;
    config.worlds[0].save_retry.initial = Duration::from_millis(20);
    config.worlds[0].save_retry.max = Duration::from_millis(60);
    config.worlds[0].save_retry.budget = Duration::from_millis(140);
    seed(&config, &["Player"]);
    let server = Server::start(config).await.unwrap();
    let mut bot = world_session(&server, tls, "Player").await;
    let id = create(&mut bot, "BudgetHero").await;
    let entry = bot.select_character(id).await.unwrap();
    bot.zone_ready(entry.zone).await.unwrap();
    let db = rusqlite::Connection::open(&server.config().storage.path).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    timeout(Duration::from_secs(2), server.shutdown())
        .await
        .unwrap()
        .unwrap();
    closed(&mut bot, DisconnectReason::Shutdown).await;
    db.execute_batch("ROLLBACK").unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn srv_010_zone_panic_saves_residents_disconnects_and_rehomes_new_entries() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["First", "Second", "Third"]);
    let server = Server::start(config).await.unwrap();
    let mut first = world_session(&server, tls.clone(), "First").await;
    let first_id = create(&mut first, "FirstHero").await;
    let enter = first.select_character(first_id).await.unwrap();
    first.zone_ready(enter.zone).await.unwrap();
    let mut second = world_session(&server, tls.clone(), "Second").await;
    let second_id = create(&mut second, "SecondHero").await;
    let second_enter = second.select_character(second_id).await.unwrap();
    second.zone_ready(second_enter.zone).await.unwrap();
    assert!(matches!(
        recv_without_social_notices_or_clock(&mut first).await.unwrap(),
        ServerMessage::EntitySpawn(_)
    ));

    for id in [first_id, second_id] {
        server
            .storage()
            .move_character(CharId(id), enter.zone, [33.0, 0.0, 33.0], 0.0)
            .unwrap()
            .await
            .unwrap();
    }
    assert!(server.panic_zone(WORLD, enter.zone).await);
    closed(&mut first, DisconnectReason::Other).await;
    closed(&mut second, DisconnectReason::Other).await;
    for (id, expected) in [(first_id, enter.position), (second_id, second_enter.position)] {
        let saved = server
            .storage()
            .load_character(CharId(id))
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.state.position, expected);
    }
    let mut third = world_session(&server, tls, "Third").await;
    let id = create(&mut third, "ThirdHero").await;
    let enter = third.select_character(id).await.unwrap();
    assert_eq!(enter.zone, 2);
    assert!(third.zone_ready(enter.zone).await.unwrap().entities.is_empty());
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn srv_011_return_after_zone_failure_completes_the_requested_reply() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::srv_011_return_after_zone_failure_completes_the_requested_reply"
    )) {
        return;
    }
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    config.storage.busy_timeout = Duration::from_millis(25);
    config.storage.task.max_write_retries = 0;
    config.worlds[0].save_retry.initial = Duration::from_millis(250);
    seed(&config, &["Player"]);
    let audit = Audit::default();
    let server = Server::start(config)
        .with_subscriber(audit.subscriber("cs_server::world::session"))
        .await
        .unwrap();
    let mut bot = world_session(&server, tls, "Player").await;
    let id = create(&mut bot, "DepartingHero").await;
    let enter = bot.select_character(id).await.unwrap();
    bot.zone_ready(enter.zone).await.unwrap();
    server
        .storage()
        .move_character(CharId(id), enter.zone, [33.0, 0.0, 33.0], 0.0)
        .unwrap()
        .await
        .unwrap();
    let db = rusqlite::Connection::open(&server.config().storage.path).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let before = server.stale_world_requests();
    bot.send(ClientMessage::ReturnToCharacterSelect(ReturnToCharacterSelect {}))
        .unwrap();
    bot.send(move_input(&enter)).unwrap();
    await_stale_count(&server, before + 1).await;
    // Hold the write lock through a save attempt, then deliver another move and a hit.
    audit.wait_for("retrying departure save").await;
    assert!(timeout(QUIET, bot.recv_without_social_notices()).await.is_err());
    assert!(
        server
            .interrupt_character_logout(WORLD, enter.zone, CharId(id))
            .await
    );
    bot.send(move_input(&enter)).unwrap();
    await_stale_count(&server, before + 2).await;
    assert!(server.panic_zone(WORLD, enter.zone).await);
    db.execute_batch("ROLLBACK").unwrap();
    assert!(matches!(
        timeout(WAIT, bot.leave_answer()).await.unwrap().unwrap(),
        LeaveAnswer::CharacterList(_)
    ));
    assert_eq!(
        server
            .storage()
            .load_character(CharId(id))
            .unwrap()
            .await
            .unwrap()
            .unwrap()
            .state
            .position,
        enter.position
    );
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn zone_entity_ids_are_allocated_per_world() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    let mut second = config.worlds[0].clone();
    second.id = 2;
    second.address = "127.0.0.2".into();
    config.worlds.push(second);
    seed(&config, &["First", "Second"]);
    let server = Server::start(config).await.unwrap();
    let mut ids = Vec::new();
    for (world, account, name) in [(1, "First", "AlphaHero"), (2, "Second", "BetaHero")] {
        let ticket = issue(&server, tls.clone(), account, world).await;
        let mut bot = world_hello(server.world_addr(world).unwrap(), tls.clone()).await;
        bot.ticket(&ticket.ticket).await.unwrap();
        let id = create(&mut bot, name).await;
        let entry = bot.select_character(id).await.unwrap();
        ids.push(entry.entity);
        assert!(bot.zone_ready(entry.zone).await.unwrap().entities.is_empty());
        assert!(matches!(
            bot.return_to_character_select().await.unwrap(),
            LeaveAnswer::CharacterList(_)
        ));
        let second_entry = bot.select_character(id).await.unwrap();
        assert!(second_entry.entity > entry.entity);
    }
    assert_eq!(ids, [1, 1]);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn net_032_world_entry_recovers_from_a_full_reliable_queue() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    config.login.outbound_capacity = 1;
    config.worlds[0].address = "127.0.0.2".into();
    config.worlds[0].outbound_capacity = 1;
    let mut second = config.worlds[0].clone();
    second.id = 2;
    second.address = "127.0.0.3".into();
    second.outbound_capacity = 16;
    config.worlds.push(second);
    seed(&config, &["First", "Second"]);
    let server = Server::start(config).await.unwrap();
    for (world, account, name) in [(1, "First", "SmallQueue"), (2, "Second", "LargeQueue")] {
        let ticket = issue(&server, tls.clone(), account, world).await;
        let mut bot = world_hello(server.world_addr(world).unwrap(), tls.clone()).await;
        bot.ticket(&ticket.ticket).await.unwrap();
        let id = create(&mut bot, name).await;
        let entry = bot.select_character(id).await.unwrap();
        let ready = timeout(WAIT, bot.zone_ready(entry.zone)).await.unwrap().unwrap();
        assert!(ready.stats.is_some());
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn ticket_rejection_audit_has_reason_ip_time_and_no_ticket() {
    use std::fs::{File, read_to_string};
    use std::process::{Child, Stdio};

    struct TestServer(Child);

    impl Drop for TestServer {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let release = build_synthetic_release(ReleaseOverrides::default());
    let (work, config, _, tls) = fixture(&release);
    let log = work.path().join("audit.log");
    let ready = work.path().join("server.ready");
    let mut process = TestServer(
        super::cmd_with_clean_env()
            .args(["run", "--config"])
            .arg(config)
            .arg("--ready-file")
            .arg(&ready)
            .stdout(Stdio::null())
            .stderr(File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let address = timeout(WAIT, async {
        loop {
            let logs = read_to_string(&log).unwrap();
            if ready.exists()
                && let Some(address) = logs.lines().find_map(|line| {
                    let (_, rest) = line.split_once("login_address=Some(")?;
                    rest.split_once(')')?.0.parse().ok()
                })
            {
                break address;
            }
            assert!(process.0.try_wait().unwrap().is_none(), "{logs}");
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("server did not become ready: {}", read_to_string(&log).unwrap()));

    let mut bot = world_hello(address, tls).await;
    let secret = *b"should-not-appear-in-ticket-logs";
    rejected_ticket(&mut bot, &secret, DisconnectReason::Kicked).await;
    let logs = read_to_string(&log).unwrap();
    let line = logs
        .lines()
        .find(|line| line.contains("world_ticket_rejected"))
        .unwrap_or_else(|| panic!("missing audit event: {logs}"));
    assert!(
        line.contains("reason=world ticket is unknown")
            && line.contains("ip=127.0.0.1")
            && line.contains("time="),
        "{line}"
    );
    assert!(!logs.contains(std::str::from_utf8(&secret).unwrap()));
    assert!(!logs.contains(&format!("{:?}", secret.as_slice())));
}

#[tokio::test]
async fn t_isv_02_duplicate_and_expired_inventory_at_entry() {
    use cs_storage::{InventorySlot, ItemInstance, ItemPlace, ItemProperty, SqliteStorage, Storage};

    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("items", "[inventory]\nduplicate_state = 7")),
        extra_files: BTreeMap::from([(
            "profile/rules/inventory.luau",
            r#"
return { derive_stats = function(c)
    local blade = c.equipment.right_hand
    local hp = if blade and blade.count == 1 and blade.durability == 0
        and blade.state == 7 and blade.props["15"] == -25 then 77 else 10
    return {hp_max = hp, mp_max = 1, attack_interval = 1.5, attack_reach = 2, values = {}}
end }
"#,
        )]),
        ..Default::default()
    });
    let (_work, _path, config, tls) = fixture(&release);
    seed(&config, &["inventory"]);
    let storage = SqliteStorage::open_default(&config.storage.path).unwrap();
    let account = storage.get_account_by_name("inventory").unwrap().unwrap();
    let live_serial = (u64::from(WORLD) << 48) + 1;
    let mut blade = ItemInstance {
        serial: live_serial,
        item: 1001,
        count: 1,
        durability: 0,
        state: 0,
        expires: None,
        props: vec![ItemProperty { id: 15, value: -25 }],
    };
    let worn = InventorySlot {
        place: ItemPlace { area: 0, index: 0 },
        item: blade.clone(),
    };
    blade.serial += 1;
    blade.expires = Some(1);
    let expired = InventorySlot {
        place: ItemPlace { area: 1, index: 0 },
        item: blade,
    };
    let id = storage
        .create_character(&NewCharacter {
            account_id: account.id,
            world: WORLD,
            slot: 0,
            name: "Inventory".into(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: vec![],
            state: CharacterState {
                zone: 1,
                hp: 1,
                money: 55,
                inventory: vec![worn, expired].into(),
                ..Default::default()
            },
        })
        .unwrap()
        .id;
    drop(storage);
    let query = rusqlite::Connection::open(&config.storage.path).unwrap();
    query.execute(
        "INSERT INTO storage (owner_kind, world, owner, \"index\", serial, item, count, durability, state, expires, props)
         VALUES (0, ?1, ?2, 0, ?3, 1001, 1, 0, 0, NULL, ?4)",
        rusqlite::params![WORLD, account.id.0 as i64, live_serial as i64, b"[]"],
    ).unwrap();
    let server = Server::start(config).await.unwrap();
    let mut bot = timeout(WAIT, world_session(&server, tls, "inventory"))
        .await
        .unwrap();
    let entered = timeout(WAIT, bot.select_character(id.0)).await.unwrap().unwrap();
    assert_eq!(entered.self_state.equipment[0].item, 1001);
    assert_eq!(entered.self_state.hp_max, 77);
    let entry = timeout(WAIT, bot.zone_ready(entered.zone))
        .await
        .unwrap()
        .unwrap();
    let snapshot = entry.inventory.unwrap();
    assert_eq!((snapshot.money, snapshot.weight), (55, 3500));
    assert_eq!(snapshot.slots.len(), 1);
    assert_eq!(snapshot.slots[0].inst.state, 7);
    assert_eq!(snapshot.slots[0].inst.props[0].value, -25);
    assert_eq!(entry.inventory_updates.len(), 1);
    let expiration = &entry.inventory_updates[0];
    assert_eq!(expiration.reason, cs_bot::proto::InventoryReason::Expire);
    assert_eq!(expiration.notice.as_ref().unwrap().text, "items.expired");
    bot.request_inventory().unwrap();
    assert_eq!(timeout(WAIT, bot.inventory()).await.unwrap().unwrap(), snapshot);
    server.shutdown().await.unwrap();
    let expired_count: i64 = query
        .query_row(
            "SELECT count(*) FROM item_log WHERE kind = 'expire' AND from_character = ?1",
            [id.0 as i64],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(expired_count, 1);
    let remaining: i64 = query
        .query_row(
            "SELECT count(*) FROM inventory WHERE character = ?1",
            [id.0 as i64],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(remaining, 1);
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_isv_04_bot_put_take_and_t_isv_13_pending_transfer() {
    use super::network_support::{item_storage_barrier, zone_barrier};
    use cs_bot::proto::{EntityKind, InventoryReason, ItemCode};
    use cs_storage::{ItemHoldings, ItemLogEntry, ItemLogKind, ItemParty, ItemTransfer, WriteDelayHandle};

    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("items", "[inventory]\ncapacity = 1")),
        extra_files: BTreeMap::from([(
            "profile/rules/inventory.luau",
            "return { carry_capacity = function(c) return 3500 end }",
        )]),
        ..Default::default()
    });
    let (_work, _path, mut config, tls) = fixture(&release);
    config.storage.busy_timeout = WAIT;
    let db_path = config.storage.path.clone();
    seed(&config, &["packer", "receiver"]);
    let delay = WriteDelayHandle::new(Duration::ZERO);
    let server = Server::start_with_write_delay(config, delay.clone())
        .await
        .unwrap();
    let mut a = timeout(WAIT, world_session(&server, tls.clone(), "packer"))
        .await
        .unwrap();
    let mut b = timeout(WAIT, world_session(&server, tls, "receiver"))
        .await
        .unwrap();
    let aid = CharId(timeout(WAIT, create(&mut a, "Packer")).await.unwrap());
    let bid = CharId(timeout(WAIT, create(&mut b, "Receiver")).await.unwrap());
    let start = timeout(WAIT, a.select_character(aid.0)).await.unwrap().unwrap();
    let entry = timeout(WAIT, a.zone_ready(start.zone)).await.unwrap().unwrap();
    assert_eq!(entry.inventory.unwrap().capacity, 3500);
    let receiver = timeout(WAIT, b.select_character(bid.0)).await.unwrap().unwrap();
    let zone = receiver.zone;
    let entry = timeout(WAIT, b.zone_ready(zone)).await.unwrap().unwrap();
    assert!(entry.inventory.unwrap().slots.is_empty());
    timeout(WAIT, async {
        loop {
            if matches!(a.recv_without_social_notices().await.unwrap(), ServerMessage::EntitySpawn(spawn)
                if spawn.id == receiver.entity && spawn.kind == EntityKind::Player)
            {
                break;
            }
        }
    })
    .await
    .expect("packer did not see the receiver enter");
    item_storage_barrier(&server).await;
    assert_eq!(
        timeout(WAIT, server.put_items_for_test(WORLD, zone, aid, 1001, 1, true))
            .await
            .unwrap(),
        ItemCode::Ok
    );
    let put = timeout(WAIT, a.inventory_update()).await.unwrap().unwrap();
    assert_eq!(put.reason, InventoryReason::Script);
    assert_eq!(put.weight.unwrap().weight, 3500);
    let serial = put.changes[0].inst.as_ref().unwrap().serial;
    assert_eq!(
        server.put_items_for_test(WORLD, zone, aid, 1001, 1, true).await,
        ItemCode::TooHeavy
    );
    assert_eq!(
        server.put_items_for_test(WORLD, zone, aid, 2001, 1, false).await,
        ItemCode::Ok
    );
    let grant = timeout(WAIT, a.inventory_update()).await.unwrap().unwrap();
    assert_eq!(grant.weight.unwrap().weight, 4700);
    let grant_serial = grant.changes[0].inst.as_ref().unwrap().serial;
    assert_eq!(
        server
            .take_items_for_test(WORLD, zone, aid, grant_serial, 1, Some(17))
            .await,
        ItemCode::Ok
    );
    let take = timeout(WAIT, a.inventory_update()).await.unwrap().unwrap();
    assert_eq!(take.weight.unwrap().weight, 3500);
    assert!(take.changes[0].inst.is_none());
    let result = timeout(WAIT, a.item_result()).await.unwrap().unwrap();
    assert_eq!((result.seq, result.code), (17, ItemCode::Ok));
    assert_eq!(
        server
            .take_items_for_test(WORLD, zone, aid, grant_serial, 1, Some(18))
            .await,
        ItemCode::Stale
    );
    let result = timeout(WAIT, a.item_result()).await.unwrap().unwrap();
    assert_eq!((result.seq, result.code), (18, ItemCode::Stale));

    let item = cs_storage::ItemInstance {
        serial,
        item: 1001,
        count: 1,
        durability: 0,
        state: 0,
        expires: None,
        props: vec![],
    };
    let slot = cs_storage::InventorySlot {
        place: cs_storage::ItemPlace { area: 1, index: 0 },
        item: item.clone(),
    };
    let audit = |kind| ItemLogEntry {
        time: 2_000_000_000,
        kind,
        item: Some(item.clone()),
        related_serial: None,
        from: Some(ItemParty::Character {
            id: aid,
            name: "Packer".into(),
        }),
        to: Some(ItemParty::Character {
            id: bid,
            name: "Receiver".into(),
        }),
        zone,
        money: 0,
    };
    let plan = ItemTransfer {
        quests: Default::default(),
        characters: vec![
            (aid, ItemHoldings::default()),
            (
                bid,
                ItemHoldings {
                    slots: vec![slot],
                    money: 0,
                    revision: 0,
                },
            ),
        ],
        storage: None,
        log: vec![audit(ItemLogKind::TradeOut), audit(ItemLogKind::TradeIn)],
    };
    item_storage_barrier(&server).await;
    let sql = rusqlite::Connection::open(&db_path).unwrap();
    // Keep the write pending until the observer has checked the zone and client.
    sql.execute_batch("BEGIN IMMEDIATE").unwrap();
    delay.set_delay(Duration::from_millis(500));
    let commit = server.transfer_items_for_test(WORLD, zone, plan);
    let observe = async {
        timeout(WAIT, async {
            while server.test_item_transfers(WORLD, zone, aid, None).await != Some((true, false)) {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("transfer did not reach the pending state");
        crate::zone_network::wait_for_ticks(&server, zone, 2).await;
        assert_eq!(
            server
                .take_items_for_test(WORLD, zone, aid, serial, 1, None)
                .await,
            ItemCode::Busy
        );
        zone_barrier(&mut a, start.entity, |message| {
            matches!(message, ServerMessage::InventoryUpdate(_))
        })
        .await;
        sql.execute_batch("COMMIT").unwrap();
    };
    let (result, ()) = timeout(WAIT, async { tokio::join!(commit, observe) })
        .await
        .expect("durable transfer did not finish");
    assert_eq!(result, ItemCode::Ok);
    delay.set_delay(Duration::ZERO);
    assert_eq!(
        timeout(WAIT, a.inventory_update()).await.unwrap().unwrap().reason,
        InventoryReason::Trade
    );
    let received = timeout(WAIT, b.inventory_update()).await.unwrap().unwrap();
    assert_eq!((received.reason, received.money), (InventoryReason::Trade, None));
    let store = server.storage();
    let committed = store.load_character(bid).unwrap().await.unwrap().unwrap().state;
    assert_eq!(
        (
            committed.inventory[0].item.serial,
            committed.money,
            committed.item_revision
        ),
        (serial, 0, 1)
    );
    server.shutdown().await.unwrap();
}

#[path = "items.rs"]
mod items;

/// One request of each war-range type (0x0d00 to 0x0dff) with the replies a living character
/// with no war, duel, arena, report, election or castle state gets, `npc` being no NPC.
fn war_cases(npc: u32) -> Vec<(cs_bot::proto::ClientMessage, Vec<cs_bot::proto::ServerMessage>)> {
    use cs_bot::proto::{self as p, ClientMessage as C, ServerMessage as S};

    let duel = |other, code| {
        S::DuelState(p::DuelState {
            state: p::DuelPhase::None,
            other,
            code,
            result: None,
        })
    };
    let arena = |op| {
        S::ArenaResult(p::ArenaResult {
            op,
            code: p::WkcCode::NotAllowed,
        })
    };
    let question = |op| {
        C::Question(p::Question {
            op,
            name: None,
            text: None,
            count: None,
            code: None,
        })
    };
    vec![
        (
            C::WarInfoRequest(p::WarInfoRequest { war: 9 }),
            vec![
                S::WarObjectives(p::WarObjectives {
                    war: 9,
                    owners: vec![],
                }),
                S::WarScore(p::WarScore {
                    war: 9,
                    scores: vec![],
                }),
            ],
        ),
        (
            C::EventJoin(p::EventJoin { war: 9, join: true }),
            vec![S::EventJoinResult(p::EventJoinResult {
                war: 9,
                joined: false,
                code: p::WkcCode::NotFound,
            })],
        ),
        (
            C::RoomEventJoin(p::RoomEventJoin { event: 4, join: true }),
            vec![S::RoomEventState(p::RoomEventState {
                event: 4,
                phase: p::RoomEventPhase::None,
                code: p::WkcCode::NotOpen,
                joined: 0,
                scores: vec![],
                winner: None,
                seconds: None,
            })],
        ),
        (
            C::DuelChallenge(p::DuelChallenge {
                target: "Opponent".into(),
            }),
            vec![duel(Some("Opponent".into()), p::WkcCode::NotFound)],
        ),
        (
            C::DuelAnswer(p::DuelAnswer { accept: true }),
            vec![duel(None, p::WkcCode::Nothing)],
        ),
        (
            C::ArenaListRequest(p::ArenaListRequest { npc, page: 0 }),
            vec![arena(p::ArenaOp::List)],
        ),
        (
            C::ArenaCreate(p::ArenaCreate {
                npc,
                kind: p::ArenaKind::Clan,
                name: "Room".into(),
                password: None,
            }),
            vec![arena(p::ArenaOp::Create)],
        ),
        (
            C::ArenaJoin(p::ArenaJoin {
                npc,
                room: 7,
                spectate: false,
                password: None,
            }),
            vec![arena(p::ArenaOp::Join)],
        ),
        (
            C::ArenaJoin(p::ArenaJoin {
                npc,
                room: 7,
                spectate: true,
                password: Some("Key".into()),
            }),
            vec![arena(p::ArenaOp::Spectate)],
        ),
        (
            C::LobbyAction(p::LobbyAction {
                action: p::LobbyActionKind::Ready,
            }),
            vec![S::LobbyResult(p::LobbyResult {
                action: p::LobbyActionKind::Ready,
                code: p::WkcCode::NotMember,
            })],
        ),
        (
            C::LobbyChat(p::LobbyChat {
                from: None,
                text: "Hello".into(),
            }),
            vec![],
        ),
        (
            C::LobbyBet(p::LobbyBet {
                slot: 2,
                op: p::LobbyBetOp::Remove,
                at: None,
                serial: None,
                count: 0,
            }),
            vec![S::LobbyBets(p::LobbyBets {
                slots: vec![],
                code: p::WkcCode::NotMember,
            })],
        ),
        (
            C::Report(p::Report {
                name: "Opponent".into(),
                charge: "Example".into(),
            }),
            vec![S::ReportResult(p::ReportResult {
                code: p::WkcCode::NotFound,
            })],
        ),
        (
            C::ReportListRequest(p::ReportListRequest { page: 3 }),
            vec![S::ReportList(p::ReportList {
                page: 3,
                pages: 1,
                rows: vec![],
                code: p::WkcCode::NotAllowed,
            })],
        ),
        (
            C::ReportVote(p::ReportVote {
                report: 8,
                vote: p::ReportVoteKind::Consent,
            }),
            vec![S::ReportVoteResult(p::ReportVoteResult {
                report: 8,
                code: p::WkcCode::NotAllowed,
            })],
        ),
        (question(p::QuestionOp::Answer), vec![]),
        (
            question(p::QuestionOp::Status),
            vec![S::Question(p::Question {
                op: p::QuestionOp::Status,
                name: None,
                text: None,
                count: None,
                code: Some(p::WkcCode::NotAllowed),
            })],
        ),
        (
            C::ElectionRequest(p::ElectionRequest {
                npc,
                op: p::ElectionOp::PostPlan,
                name: None,
                text: Some("Plan".into()),
            }),
            vec![S::ElectionReply(p::ElectionReply {
                op: p::ElectionOp::PostPlan,
                code: p::WkcCode::NotAllowed,
                phase: None,
                starts: None,
                ends: None,
                nominees: vec![],
                text: None,
            })],
        ),
        (
            C::ImpeachRequest(p::ImpeachRequest {
                npc: None,
                op: p::ImpeachRequestOp::SenateVote,
                in_favour: Some(true),
            }),
            vec![S::ImpeachReply(p::ImpeachReply {
                op: p::ImpeachReplyOp::SenateVote,
                code: p::WkcCode::NotInProgress,
                phase: None,
                ends: None,
                names: vec![],
            })],
        ),
        (
            C::RulerCommand(p::RulerCommand {
                command: p::RulerCommandKind::Prize,
                rate: None,
                name: Some("Opponent".into()),
                amount: Some(800),
                weather: None,
                text: None,
            }),
            vec![S::RulerCommandResult(p::RulerCommandResult {
                command: p::RulerCommandKind::Prize,
                code: p::WkcCode::NotRuler,
            })],
        ),
        (
            C::TreasuryRequest(p::TreasuryRequest {
                npc,
                op: p::TreasuryOp::Rate,
                rate: None,
                text: None,
            }),
            vec![S::TreasuryReply(p::TreasuryReply {
                op: p::TreasuryOp::Rate,
                code: p::WkcCode::NotAllowed,
                amount: None,
                rate: None,
                text: None,
            })],
        ),
        (
            C::MapVoteRequest(p::MapVoteRequest {
                npc,
                op: p::MapVoteRequestOp::Vote,
                zone: Some(2),
            }),
            vec![S::MapVoteReply(p::MapVoteReply {
                npc,
                op: p::MapVoteReplyOp::Vote,
                code: p::WkcCode::NotAllowed,
                closes_in: None,
                zones: vec![],
                voted: None,
            })],
        ),
        (
            C::SiegeRequest(p::SiegeRequest {
                npc,
                castle: 4,
                op: p::SiegeOp::SetFee,
                town: None,
                rate: None,
                fee: Some(10),
            }),
            vec![S::SiegeReply(p::SiegeReply {
                castle: 4,
                op: p::SiegeOp::SetFee,
                code: p::WkcCode::NotAllowed,
                clans: vec![],
                applicants: 0,
                chosen: 0,
                fee: None,
                schedule: vec![],
                rates: vec![],
                collected: None,
                own_listed: false,
            })],
        ),
        (
            C::CloakBuy(p::CloakBuy {
                npc,
                cloak: 6,
                colour: 0x12_34_56,
            }),
            vec![S::CloakResult(p::CloakResult {
                cloak: 6,
                code: p::WkcCode::NotAllowed,
            })],
        ),
    ]
}

// T-MSG-32. The live dispatcher replies in order and keeps the session usable.
#[tokio::test]
async fn t_msg_32_war_replies_in_request_order() {
    use cs_bot::proto::{ClientMessage as C, ServerMessage as S};

    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    config.limits.rate_war_burst = 40;
    config.limits.rate_chat_burst = 10;
    seed(&config, &["Player"]);
    let server = Server::start(config).await.unwrap();
    let mut client = world_session(&server, tls, "Player").await;
    let id = create(&mut client, "WarTester").await;
    let entry = client.select_character(id).await.unwrap();
    client.zone_ready(entry.zone).await.unwrap();

    let cases = war_cases(42);
    let war = 0x0d00..=0x0dff;
    let mut tested: Vec<_> = cases.iter().map(|(request, _)| request.id()).collect();
    tested.dedup();
    assert_eq!(
        tested,
        C::IDS
            .iter()
            .copied()
            .filter(|id| war.contains(id))
            .collect::<Vec<_>>()
    );

    let mut expected = Vec::new();
    for (request, replies) in cases {
        client.send(request).unwrap();
        expected.extend(replies);
    }
    client.target_hp(entry.entity).unwrap();

    let actual = timeout(WAIT, async {
        let mut replies = Vec::new();
        loop {
            match client.recv_without_social_notices().await.unwrap() {
                S::TargetHp(reply) if reply.id == entry.entity => break replies,
                message if war.contains(&message.id()) => replies.push(message),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(actual, expected);
    server.shutdown().await.unwrap();
}

/// CHA-002 (Q-1334): a new character starts at level 1 with experience 0, hp and mp at the first derivation's
/// maxima, empty `free_stat_points` and `free_skill_points` pools, every counter 0 and `characters.start_money`.
#[tokio::test]
async fn cha_002_q_1334_new_character_starting_values() {
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name='world-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['looks', 'characters', 'items']\n",
            ),
            ("profile/characters.toml", "start_money = 12345\n"),
            (
                "profile/items.toml",
                "[inventory]\nmoney_max = 20000\n[stats]\npoints_stat = 'free_stat_points'\n",
            ),
            (
                "profile/rules/derive_stats.luau",
                r#"
return { derive_stats = function(c)
    assert(c.level == 1 and c.money == 12345)
    assert(c.base_stats.free_stat_points == 0 and c.base_stats.free_skill_points == 0)
    return { hp_max = 321 + c.level, mp_max = 86 + c.level, attack_interval = 1.5, attack_reach = 2, values = {} }
end }
"#,
            ),
            (
                "tables/stats.toml",
                "[[row]]\nid = 30\nkey = 'free_stat_points'\n[[row]]\nid = 31\nkey = 'free_skill_points'\n",
            ),
        ]),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player"]);
    let server = Server::start(config).await.unwrap();
    let mut bot = world_session(&server, tls, "Player").await;
    let id = create(&mut bot, "StartingHero").await;

    let saved = server
        .storage()
        .load_character(CharId(id))
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .state;
    assert_eq!((saved.level, saved.experience), (1, 0));
    assert_eq!((saved.hp, saved.mp), (322, 87));
    assert_eq!(saved.money, 12345);
    assert!(
        saved.stats.iter().all(|stat| ![30, 31].contains(&stat.id)),
        "{:?}",
        saved.stats
    );
    assert!(saved.skill_points.is_empty());
    assert_eq!(saved.standing, cs_storage::WarStanding::default());
    assert_eq!((saved.standing.points, saved.standing.points_month), (0, 0));
    assert_eq!((saved.last_death_loss, saved.last_killer_player), (0, false));

    let enter = bot.select_character(id).await.unwrap();
    let state = &enter.self_state;
    assert_eq!(
        (
            state.level,
            state.experience,
            state.hp,
            state.hp_max,
            state.mp,
            state.mp_max
        ),
        (1, 0, 322, 322, 87, 87)
    );
    let pools: Vec<_> = state.stats.iter().map(|stat| (stat.id, stat.value)).collect();
    assert_eq!(pools, [(30, 0), (31, 0)]);
    bot.zone_ready(enter.zone).await.unwrap();
    bot.request_inventory().unwrap();
    let money = timeout(WAIT, async {
        loop {
            if let ServerMessage::Inventory(inventory) = bot.recv().await.unwrap() {
                return inventory.money;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(money, 12345);
    server.shutdown().await.unwrap();
}

/// Sends `requests` and returns the first `count` war-range replies. War replies keep request
/// order (T-MSG-32).
async fn war_replies(client: &mut Bot, requests: &[ClientMessage], count: usize) -> Vec<ServerMessage> {
    for request in requests {
        client.send(request.clone()).unwrap();
    }
    let mut replies = Vec::new();
    let received = timeout(WAIT, async {
        while replies.len() < count {
            let message = client.recv_without_social_notices().await.unwrap();
            if (0x0d00..=0x0dff).contains(&message.id()) {
                replies.push(message);
            }
        }
    })
    .await;
    assert!(received.is_ok(), "only {replies:?}");
    replies
}

// WAR-133: a dead character's war-range requests are answered as a living one's, except
// `DuelChallenge`, an accepting `DuelAnswer`, `ArenaCreate`, `ArenaJoin`, `EventJoin { join }` and
// `CloakBuy`, whose replies carry `dead`.
#[tokio::test]
async fn war_133_dead_character_war_reply_matrix() {
    use cs_bot::proto::{self as p, ClientMessage as C, ServerMessage as S};
    use cs_storage::{SqliteStorage, Storage as _};

    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    config.limits.rate_war_burst = 80;
    config.limits.rate_chat_burst = 10;
    let accounts = ["Living", "Fallen"];
    seed(&config, &accounts);
    let storage = SqliteStorage::open_default(&config.storage.path).unwrap();
    let ids = accounts.map(|name| {
        let account = storage.get_account_by_name(name).unwrap().unwrap();
        storage
            .create_character(&NewCharacter {
                account_id: account.id,
                world: WORLD,
                slot: 0,
                name: format!("{name}Tester"),
                nation: 1,
                race: 1,
                class: 1,
                appearance: vec![],
                state: CharacterState {
                    zone: 1,
                    hp: if name == "Fallen" { 0 } else { 50 },
                    ..Default::default()
                },
            })
            .unwrap()
            .id
    });
    drop(storage);
    let server = Server::start(config).await.unwrap();
    let cases = war_cases(42);
    // Leaving an event and declining a duel each have one reply as well.
    let count = cases.iter().map(|(_, replies)| replies.len()).sum::<usize>() + 2;
    let mut requests: Vec<_> = cases.into_iter().map(|(request, _)| request).collect();
    requests.extend([
        C::EventJoin(p::EventJoin { war: 9, join: false }),
        C::DuelAnswer(p::DuelAnswer { accept: false }),
    ]);

    let mut replies = Vec::new();
    for (account, id) in accounts.into_iter().zip(ids) {
        let mut client = world_session(&server, tls.clone(), account).await;
        let id = id.0;
        let entry = client.select_character(id).await.unwrap();
        client.zone_ready(entry.zone).await.unwrap();
        replies.push(war_replies(&mut client, &requests, count).await);
    }
    let [living, dead] = <[_; 2]>::try_from(replies).unwrap();

    // The reply a living character gets, carrying `dead`, and which request kind it answers.
    let with_dead = |message: &S| -> (S, &'static str) {
        let mut message = message.clone();
        let kind = match &mut message {
            S::DuelState(reply) => {
                reply.code = p::WkcCode::Dead;
                "duel"
            }
            S::ArenaResult(reply) => {
                reply.code = p::WkcCode::Dead;
                "arena"
            }
            S::EventJoinResult(reply) => {
                reply.code = p::WkcCode::Dead;
                "event_join"
            }
            S::CloakResult(reply) => {
                reply.code = p::WkcCode::Dead;
                "cloak"
            }
            _ => "other",
        };
        (message, kind)
    };
    // No request is dropped for death alone.
    assert_eq!(living.len(), dead.len(), "{living:?}\n{dead:?}");
    let mut changed = Vec::new();
    for (alive, dead) in living.iter().zip(&dead) {
        if alive != dead {
            let (expected, kind) = with_dead(alive);
            assert_eq!(dead, &expected);
            changed.push(kind);
        }
    }
    // Challenge and accepting answer; create, join and spectate; join (not leave); the cloak.
    assert_eq!(
        changed,
        ["event_join", "duel", "duel", "arena", "arena", "arena", "cloak"]
    );
    server.shutdown().await.unwrap();
}
