use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use std::time::Duration;

use cs_bot::{
    Bot, BotTls, Motion,
    proto::{
        ClientMessage, DisconnectReason, Emote, EnterWorld, EntityDespawnReason, Hello, MoveInput, MoveMode,
        Posture, Role, ServerMessage, SessionState, ZoneRules, server_message_info,
    },
};
use cs_formats::zone::{CellType, Face, Grid, GridLists, Zone};
use cs_server::config::ServerConfig;
use cs_server::rules_provider::{PlayerView, ZoneRulesProvider, ZoneRulesValues};
use cs_server::server::Server;
use cs_storage::{CharId, SqliteStorage, Storage, ZoneId};
use tempfile::TempDir;
use tokio::time::{sleep, timeout};

use super::login_network::{PASSWORD, begin, closed, connect, fixture_with_toml, hello, seed};
use super::network_support::{
    is_server_clock, recv_without_social_notices_or_clock, session_barrier, zone_barrier,
};
use super::world_network::await_stale_count;
use super::{
    BuiltRelease, NO_REGEN, QUIET, ReleaseOverrides, WAIT, build_synthetic_release, minimal_valid_zone_bytes,
    seed_character, zone_rows,
};

const WORLD: u16 = 1;

pub(super) async fn wait_for_ticks(server: &Server, zone: u16, count: u64) {
    let ticks = || {
        server
            .zone_tick_stats()
            .into_iter()
            .find(|stats| stats.zone == zone)
            .unwrap()
            .ticks
    };
    let target = ticks() + count;
    timeout(WAIT, async {
        while ticks() < target {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("zone did not finish the required ticks");
}

#[cfg(feature = "test-hooks")]
async fn advance_ticks(server: &Server, count: u64) {
    use cs_server::server::{CombatTestCommand, CombatTestReply};
    assert!(matches!(
        timeout(
            WAIT,
            server.test_combat(WORLD, 1, CombatTestCommand::AdvanceTicks(count))
        )
        .await
        .unwrap(),
        Some(CombatTestReply::TickTimes { .. })
    ));
}

fn fixture(release: &BuiltRelease) -> (TempDir, PathBuf, ServerConfig, BotTls) {
    // The interest test keeps 200 world sockets open and opens a login socket for each bot.
    fixture_with_toml(
        release,
        "[limits]\nmax_connections_per_ip = 220\nnew_connections_per_ip_per_minute = 420\n",
    )
}

async fn world(server: &Server, tls: BotTls, account: &str) -> Bot {
    let mut login = begin(server.login_addr().unwrap(), tls.clone()).await;
    timeout(WAIT, login.login(account, PASSWORD))
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ticket = timeout(WAIT, login.select_server(WORLD)).await.unwrap().unwrap();
    let mut bot = connect(server.world_addr(WORLD).unwrap(), tls).await;
    bot.hello(Hello {
        role: Role::World,
        ..hello()
    })
    .await
    .unwrap()
    .unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    bot
}

async fn enter(server: &Server, tls: BotTls, account: &str, character: CharId) -> (Bot, EnterWorld) {
    let mut bot = world(server, tls, account).await;
    let enter = timeout(WAIT, bot.select_character(character.0))
        .await
        .unwrap()
        .unwrap();
    timeout(WAIT, bot.zone_ready(enter.zone)).await.unwrap().unwrap();
    (bot, enter)
}

fn setup(db: &SqliteStorage, account: &str, character: &str, zone: u16, position: [f32; 3]) -> CharId {
    let account = db.get_account_by_name(account).unwrap().unwrap();
    let id = seed_character(db, account.id, 0, character);
    let mut character = db.load_character(id).unwrap().unwrap();
    character.state.hp = 100;
    character.state.mp = 50;
    character.state.zone = zone;
    character.state.position = position;
    db.save_character_state(id, &character.state).unwrap();
    id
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

async fn motion(bot: &mut Bot) -> Motion {
    timeout(WAIT, bot.motion()).await.unwrap().unwrap()
}

const WARPS: &str = r#"
format = 1
start = { position = [4.0, 0.0, 4.0], heading = 0.0 }

[[warp]]
id = 1
trigger = { circle = [4.5, 4.0, 0.15] }
to_zone = 1
to_position = [20.0, 0.0, 4.0]
to_heading = 0.2
nations = [1]
min_level = 1

[[warp]]
id = 2
trigger = { rects = [[20.25, 3.75, 21.0, 4.25]] }
to_zone = 2
to_position = [24.0, 0.875, 24.0]
"#;

#[tokio::test]
async fn war_023_t_msg_04_zone_rules_decode_before_zone_entered() {
    let info = server_message_info(0x0d0a).unwrap();
    assert!(info.states.contains(&SessionState::Entering));
    assert!(info.states.contains(&SessionState::ZoneLoading));

    let rows = zone_rows()
        .replacen(
            "id = 1\n",
            "id = 1\nhostility = 7\ntrade_other_nations = true\n",
            1,
        )
        .replacen("id = 2\n", "id = 2\ntalk_other_nations = true\n", 1);
    let release = build_synthetic_release(ReleaseOverrides {
        zone_rows: Some(rows),
        extra_files: BTreeMap::from([("zones/synthetic.cszsrv", WARPS)]),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = setup(&db, "Player", "Traveler", 1, [20.0, 0.0, 4.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let mut bot = world(&server, tls, "Player").await;

    // The bot requires EnterWorld before ZoneReady and collects rules only until ZoneEntered.
    let enter = timeout(WAIT, bot.select_character(id.0)).await.unwrap().unwrap();
    assert_eq!(enter.zone, 1);
    let entry = timeout(WAIT, bot.zone_ready(enter.zone)).await.unwrap().unwrap();
    assert_eq!(entry.entered.zone, 1);
    assert_eq!(
        entry.quest_lists,
        [cs_bot::proto::QuestList {
            part: 0,
            parts: 1,
            records: Vec::new(),
        }],
    );
    assert_eq!(
        entry.rules,
        Some(ZoneRules {
            zone: 1,
            hostility: Some(7),
            trade_other_nations: true,
            talk_other_nations: false,
            tax_percent: 0,
            flags: 0,
        })
    );

    bot.move_input(input([20.4, 0.0, 4.0], 1, MoveMode::Walk, None))
        .unwrap();
    let Motion::ZoneChange(change) = motion(&mut bot).await else {
        panic!("expected ZoneChange");
    };
    assert_eq!(change.zone, 2);
    let entry = timeout(WAIT, bot.zone_ready(change.zone)).await.unwrap().unwrap();
    assert_eq!(entry.entered.zone, 2);
    assert!(entry.quest_lists.is_empty());
    assert_eq!(
        entry.rules,
        Some(ZoneRules {
            zone: 2,
            hostility: None,
            trade_other_nations: false,
            talk_other_nations: true,
            tax_percent: 0,
            flags: 0,
        })
    );
    server.shutdown().await.unwrap();
}

struct MutableZoneRules {
    tax: AtomicU8,
    flagged_tax: AtomicU8,
    flagged: CharId,
}

impl ZoneRulesProvider for MutableZoneRules {
    fn rules(&self, _zone: ZoneId, player: &PlayerView) -> ZoneRulesValues {
        let flagged = player.character == self.flagged;
        let tax = self.tax.load(Ordering::Relaxed);
        ZoneRulesValues {
            tax_percent: if flagged {
                tax + self.flagged_tax.load(Ordering::Relaxed)
            } else {
                tax
            },
            flags: u32::from(flagged) << 16,
            ..ZoneRulesValues::default()
        }
    }
}

async fn receive_zone_rules(bot: &mut Bot) -> ZoneRules {
    timeout(WAIT, async {
        loop {
            if let ServerMessage::ZoneRules(rules) = bot.recv_without_social_notices().await.unwrap() {
                return rules;
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn war_023_changed_provider_rules_reach_zone_and_player() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player", "Peer", "Visitor", "Loading"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let player = setup(&db, "Player", "Traveler", 1, [4.0, 0.0, 4.0]);
    let peer = setup(&db, "Peer", "Companion", 1, [5.0, 0.0, 4.0]);
    let visitor = setup(&db, "Visitor", "Explorer", 2, [4.0, 0.0, 4.0]);
    let loading = setup(&db, "Loading", "Arrival", 1, [6.0, 0.0, 4.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let provider = Arc::new(MutableZoneRules {
        tax: AtomicU8::new(5),
        flagged_tax: AtomicU8::new(0),
        flagged: player,
    });
    assert!(server.register_zone_rules_provider(provider.clone()));
    let mut player_bot = world(&server, tls.clone(), "Player").await;
    let entry = timeout(WAIT, player_bot.select_character(player.0))
        .await
        .unwrap()
        .unwrap();
    let entry = timeout(WAIT, player_bot.zone_ready(entry.zone))
        .await
        .unwrap()
        .unwrap();
    let rules = entry.rules.unwrap();
    assert_eq!((rules.zone, rules.tax_percent, rules.flags), (1, 5, 1 << 16));
    let (mut peer_bot, _) = enter(&server, tls.clone(), "Peer", peer).await;
    let (mut visitor_bot, _) = enter(&server, tls.clone(), "Visitor", visitor).await;
    let mut loading_bot = world(&server, tls, "Loading").await;
    let entry = timeout(WAIT, loading_bot.select_character(loading.0))
        .await
        .unwrap()
        .unwrap();

    provider.tax.store(12, Ordering::Relaxed);
    timeout(WAIT, server.rules_changed(1)).await.unwrap();
    for (bot, flags) in [(&mut player_bot, 1 << 16), (&mut peer_bot, 0)] {
        let rules = receive_zone_rules(bot).await;
        assert_eq!((rules.zone, rules.tax_percent, rules.flags), (1, 12, flags));
    }
    let is_rules = |message: &ServerMessage| matches!(message, ServerMessage::ZoneRules(_));
    session_barrier(&mut visitor_bot, is_rules).await;
    assert!(
        timeout(QUIET, loading_bot.recv_without_social_notices())
            .await
            .is_err()
    );
    let entry = timeout(WAIT, loading_bot.zone_ready(entry.zone))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(entry.rules.unwrap().tax_percent, 12);

    provider.flagged_tax.store(6, Ordering::Relaxed);
    timeout(WAIT, server.player_rules_changed(1, player))
        .await
        .unwrap();
    let rules = receive_zone_rules(&mut player_bot).await;
    assert_eq!((rules.zone, rules.tax_percent, rules.flags), (1, 18, 1 << 16));
    for bot in [&mut peer_bot, &mut loading_bot, &mut visitor_bot] {
        session_barrier(bot, is_rules).await;
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_zon_12_and_ses_04_circle_teleport_then_rect_zone_change() {
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([("zones/synthetic.cszsrv", WARPS)]),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player", "Observer", "Destination"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let char_id = setup(&db, "Player", "Warper", 1, [4.0, 0.0, 4.0]);
    let observer_id = setup(&db, "Observer", "Watcher", 1, [7.0, 0.0, 4.0]);
    let destination_id = setup(&db, "Destination", "Greeter", 2, [24.0, 0.0, 25.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut watcher, _) = enter(&server, tls.clone(), "Observer", observer_id).await;
    let (mut greeter, greeter_enter) = enter(&server, tls.clone(), "Destination", destination_id).await;
    let (mut bot, starting) = enter(&server, tls.clone(), "Player", char_id).await;
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut watcher).await.unwrap(), ServerMessage::EntitySpawn(spawn) if spawn.id == starting.entity)
    );

    bot.move_input(input([4.4, 0.0, 4.0], 400, MoveMode::Walk, None))
        .unwrap();
    assert!(
        matches!(motion(&mut bot).await, Motion::Teleport(place) if place.position == [20.0, 0.0, 4.0] && place.heading == 0.2)
    );
    #[cfg(feature = "test-hooks")]
    let retained = {
        assert_eq!(
            server.zone_identity_for_test(WORLD, "wARper"),
            Some((char_id, starting.entity, 1))
        );
        assert!(server.zone_identity_for_test(WORLD + 1, "Warper").is_none());
        let (entity, send) = server
            .interest_output_for_test(WORLD, 1, observer_id, char_id)
            .await
            .unwrap();
        assert_eq!(entity, starting.entity);
        assert!(send(ServerMessage::EntityAction(cs_bot::proto::EntityAction {
            id: starting.entity,
            action: 9,
            target: None,
        })));
        assert!(
            matches!(recv_without_social_notices_or_clock(&mut bot).await.unwrap(), ServerMessage::EntityAction(value) if value.action == 9)
        );
        send
    };
    bot.send(ClientMessage::Posture(Posture { sitting: true }))
        .unwrap();
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut bot).await.unwrap(), ServerMessage::EntityState(state) if state.state & 2 != 0)
    );
    // Teleport permits a fresh sequence, including a value older than the pre-teleport input.
    let mut move_after_teleport = input([20.4, 0.0, 4.0], 0, MoveMode::Walk, None);
    move_after_teleport.heading = 0.2;
    bot.move_input(move_after_teleport).unwrap();
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut bot).await.unwrap(), ServerMessage::EntityState(state) if state.state & 2 == 0)
    );
    let Motion::ZoneChange(change) = motion(&mut bot).await else {
        panic!("expected zone change")
    };
    assert_eq!(
        (change.zone, change.position, change.heading),
        (2, [24.0, 0.875, 24.0], 0.2)
    );
    let despawn = timeout(WAIT, async {
        let mut posture_states = Vec::new();
        loop {
            match recv_without_social_notices_or_clock(&mut watcher).await.unwrap() {
                ServerMessage::EntityDespawn(despawn) => {
                    assert_eq!(
                        posture_states,
                        [true, false],
                        "posture updates precede the despawn"
                    );
                    break despawn;
                }
                ServerMessage::EntityMove(movement) => assert_eq!(movement.id, starting.entity),
                ServerMessage::EntityState(state) => {
                    assert_eq!(state.id, starting.entity);
                    posture_states.push(state.state & 2 != 0);
                }
                other => panic!("{other:?}"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        (despawn.id, despawn.reason),
        (starting.entity, EntityDespawnReason::Zone)
    );
    #[cfg(feature = "test-hooks")]
    {
        assert!(server.zone_identity_for_test(WORLD, "Warper").is_none());
        assert!(!retained(ServerMessage::EntityAction(
            cs_bot::proto::EntityAction {
                id: starting.entity,
                action: 10,
                target: None,
            }
        )));
    }
    let before = server.stale_world_requests();
    bot.move_input(input([25.0, 0.0, 24.0], 5, MoveMode::Run, None))
        .unwrap();
    greeter
        .move_input(input([24.25, 0.0, 25.0], 0, MoveMode::Walk, None))
        .unwrap();
    await_stale_count(&server, before + 1).await;
    assert_eq!(server.stale_world_requests(), before + 1);
    session_barrier(&mut greeter, |message| !is_server_clock(message)).await;
    wait_for_ticks(&server, 2, 1).await;
    assert!(
        timeout(QUIET, recv_without_social_notices_or_clock(&mut bot))
            .await
            .is_err()
    );
    let arrived = bot.zone_ready(2).await.unwrap();
    assert_eq!(arrived.entered.zone, 2);
    #[cfg(feature = "test-hooks")]
    {
        assert_eq!(
            server.zone_identity_for_test(WORLD, "WARPER"),
            Some((char_id, starting.entity, 2))
        );
        assert!(!retained(ServerMessage::EntityAction(
            cs_bot::proto::EntityAction {
                id: starting.entity,
                action: 11,
                target: None,
            }
        )));
    }
    assert_eq!(arrived.entities[0].id, greeter_enter.entity);
    assert_eq!(arrived.entities[0].position, [24.25, 0.0, 25.0]);
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut greeter).await.unwrap(), ServerMessage::EntitySpawn(spawn) if spawn.id == starting.entity)
    );
    let saved = server
        .storage()
        .load_character(char_id)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!((saved.state.zone, saved.state.position), (2, change.position));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_ses_04_cross_zone_load_timeout_leaves_destination_saved() {
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([("zones/synthetic.cszsrv", WARPS)]),
        profile_values: Some(("logout", "combat_delay = 2\n")),
        ..Default::default()
    });
    let (_work, _, mut config, tls) = fixture(&release);
    config.worlds[0].load_timeout = Duration::from_secs(5);
    seed(&config, &["Player"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = setup(&db, "Player", "Warper", 1, [20.0, 0.0, 4.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, _) = enter(&server, tls, "Player", id).await;
    #[cfg(feature = "test-hooks")]
    {
        assert!(server.set_character_combat(WORLD, 1, id, true).await);
        assert!(
            matches!(bot.logout().await.unwrap(), cs_bot::LeaveAnswer::Countdown(value) if value.seconds == 2)
        );
    }
    // A stop report may carry the last part of an earlier step. It doesn't itself cancel a countdown.
    bot.move_input(input([20.4, 0.0, 4.0], 7, MoveMode::Stop, None))
        .unwrap();
    #[cfg(feature = "test-hooks")]
    assert!(
        matches!(bot.leave_answer().await.unwrap(), cs_bot::LeaveAnswer::Countdown(value) if value.seconds == 0)
    );
    assert!(matches!(motion(&mut bot).await, Motion::ZoneChange(change) if change.zone == 2));
    closed(&mut bot, DisconnectReason::Timeout).await;
    let saved = server
        .storage()
        .load_character(id)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!((saved.state.zone, saved.state.position), (2, [24.0, 0.875, 24.0]));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_zon_12_front_wall_and_air_height_are_corrected() {
    let mut wall = Zone::from_slice(&minimal_valid_zone_bytes()).unwrap();
    wall.header.sub_cell_size = 16.0;
    let a = [4.2, 0.0, 2.0];
    let b = [4.2, 0.0, 8.0];
    let c = [4.2, 4.0, 8.0];
    let d = [4.2, 4.0, 2.0];
    wall.faces = vec![
        Face {
            vertices: [a, b, c],
            wall: true,
            arrival: false,
        },
        Face {
            vertices: [a, c, d],
            wall: true,
            arrival: false,
        },
    ];
    let cells = vec![CellType::NoCamera];
    wall.grid = Grid {
        lists: GridLists::from_lists(&cells, 1, [vec![0, 1]]).unwrap(),
        cell_types: cells,
    };
    let release = build_synthetic_release(ReleaseOverrides {
        replace_assets: BTreeMap::from([("zones/synthetic.cszone", wall.to_bytes().unwrap())]),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = setup(&db, "Player", "Walker", 1, [4.0, 0.0, 4.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, enter) = enter(&server, tls, "Player", id).await;
    for (seq, point) in [(1, [4.45, 0.0, 4.0]), (2, [4.0, 3.0, 4.0]), (3, [6.0, 0.0, 4.0])] {
        bot.move_input(input(point, seq, MoveMode::Walk, Some(9.0)))
            .unwrap();
        assert!(
            matches!(motion(&mut bot).await, Motion::Correction(c) if c.seq == seq && c.position == enter.position)
        );
    }
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_wld_01_walks_off_ledges_and_rejects_rising_or_overlong_falls() {
    let mut map = Zone::from_slice(&minimal_valid_zone_bytes()).unwrap();
    map.header.sub_cell_size = 16.0;
    for (z, height) in [(4.0, 3.0), (8.0, 10.0), (12.0, 50.0)] {
        let a = [2.0, height, z];
        let b = [6.0, height, z];
        let c = [6.0, height, z + 2.0];
        let d = [2.0, height, z + 2.0];
        for vertices in [[a, c, b], [a, d, c]] {
            map.faces.push(Face {
                vertices,
                wall: false,
                arrival: false,
            });
        }
    }
    let cells = vec![CellType::Normal];
    map.grid = Grid {
        lists: GridLists::from_lists(&cells, 1, [vec![0, 1, 2, 3, 4, 5]]).unwrap(),
        cell_types: cells,
    };
    let release = build_synthetic_release(ReleaseOverrides {
        replace_assets: BTreeMap::from([("zones/synthetic.cszone", map.to_bytes().unwrap())]),
        ..Default::default()
    });
    let (_work, _, mut config, tls) = fixture(&release);
    config.manual_zone_ticks_for_test = true;
    let scenarios = [("Three", 3.0, 5.0), ("Ten", 10.0, 9.0), ("Fifty", 50.0, 13.0)];
    seed(&config, &scenarios.map(|(name, _, _)| name));
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let ids = scenarios.map(|(name, y, z)| setup(&db, name, name, 1, [5.9, y, z]));
    drop(db);
    let server = Server::start(config).await.unwrap();
    for ((name, height, z), id) in scenarios.into_iter().zip(ids) {
        let (mut bot, entry) = enter(&server, tls.clone(), name, id).await;
        assert_eq!(entry.position, [5.9, height, z]);
        let send = |bot: &mut Bot, seq, point, mode| bot.move_input(input(point, seq, mode, None)).unwrap();
        let no_correction = |message: &ServerMessage| matches!(message, ServerMessage::MoveCorrection(_));

        send(&mut bot, 1, entry.position, MoveMode::Stop);
        zone_barrier(&mut bot, entry.entity, no_correction).await;
        advance_ticks(&server, 1).await;
        send(&mut bot, 2, [6.2, height, z], MoveMode::Run);
        zone_barrier(&mut bot, entry.entity, no_correction).await;
        advance_ticks(&server, 2).await;
        send(&mut bot, 3, [6.2, height - 0.25, z], MoveMode::Stop);
        zone_barrier(&mut bot, entry.entity, no_correction).await;
        advance_ticks(&server, 2).await;
        send(&mut bot, 4, [6.2, height, z], MoveMode::Stop);
        zone_barrier(&mut bot, entry.entity, no_correction).await;
        advance_ticks(&server, 1).await;
        assert!(
            matches!(motion(&mut bot).await, Motion::Correction(c) if c.seq == 4 && c.position == [6.2, height - 0.25, z])
        );

        advance_ticks(&server, 60).await;
        send(&mut bot, 5, [6.2, height - 0.5, z], MoveMode::Stop);
        zone_barrier(&mut bot, entry.entity, no_correction).await;
        advance_ticks(&server, 1).await;
        assert!(matches!(motion(&mut bot).await, Motion::Correction(c) if c.seq == 5));
        send(&mut bot, 6, [6.2, 0.0, z], MoveMode::Stop);
        zone_barrier(&mut bot, entry.entity, no_correction).await;
        advance_ticks(&server, 1).await;
        zone_barrier(&mut bot, entry.entity, no_correction).await;
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_wld_11_t_msg_05_and_08_relay_latest_movement_and_gate_emotes() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player", "Observer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = setup(&db, "Player", "Walker", 1, [4.0, 0.0, 4.0]);
    let other = setup(&db, "Observer", "Watcher", 1, [4.0, 0.0, 5.0]);
    drop(db);
    #[cfg(feature = "test-hooks")]
    let config = ServerConfig {
        manual_zone_ticks_for_test: true,
        ..config
    };
    let server = Server::start(config).await.unwrap();
    let (mut viewer, _) = enter(&server, tls.clone(), "Observer", other).await;
    let (mut bot, entry) = enter(&server, tls, "Player", id).await;
    assert!(matches!(
        recv_without_social_notices_or_clock(&mut viewer).await.unwrap(),
        ServerMessage::EntitySpawn(_)
    ));
    bot.send(ClientMessage::Posture(Posture { sitting: true }))
        .unwrap();
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut bot).await.unwrap(), ServerMessage::EntityState(state) if state.state & 2 != 0)
    );
    assert!(matches!(
        recv_without_social_notices_or_clock(&mut viewer).await.unwrap(),
        ServerMessage::EntityState(_)
    ));
    bot.send(ClientMessage::Posture(Posture { sitting: true }))
        .unwrap();
    bot.send(ClientMessage::Emote(Emote { action: 7 })).unwrap();
    zone_barrier(&mut bot, entry.entity, |message| !is_server_clock(message)).await;

    bot.move_input(input([4.05, 0.0, 4.0], u16::MAX, MoveMode::Run, Some(4.5)))
        .unwrap();
    #[cfg(feature = "test-hooks")]
    {
        session_barrier(&mut bot, |message| !is_server_clock(message)).await;
        advance_ticks(&server, 2).await;
    }
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut bot).await.unwrap(), ServerMessage::EntityState(state) if state.state & 2 == 0)
    );
    assert!(matches!(
        recv_without_social_notices_or_clock(&mut viewer).await.unwrap(),
        ServerMessage::EntityState(_)
    ));
    let Motion::ObserverMove(first) = motion(&mut viewer).await else {
        panic!("expected relay")
    };
    assert_eq!(first.speed, Some(4.5));
    bot.send(ClientMessage::Posture(Posture { sitting: true }))
        .unwrap();
    bot.send(ClientMessage::Posture(Posture { sitting: false }))
        .unwrap();
    bot.send(ClientMessage::Emote(Emote { action: 7 })).unwrap();
    zone_barrier(&mut bot, entry.entity, |message| !is_server_clock(message)).await;
    bot.move_input(input([4.1, 0.0, 4.0], 0, MoveMode::Run, Some(5.0)))
        .unwrap();
    bot.move_input(input([4.25, 0.0, 4.0], 1, MoveMode::Stop, None))
        .unwrap();
    #[cfg(feature = "test-hooks")]
    {
        session_barrier(&mut bot, |message| !is_server_clock(message)).await;
        advance_ticks(&server, 2).await;
    }
    let Motion::ObserverMove(last) = motion(&mut viewer).await else {
        panic!("expected last report")
    };
    #[cfg(not(feature = "test-hooks"))]
    let (last, previous) = if last.position == [4.1, 0.0, 4.0] {
        // The live loop can land a tick between TLS deliveries. The manual loop
        // above queues both reports before the tick and must coalesce them.
        assert_eq!((last.mode, last.speed), (MoveMode::Run, Some(5.0)));
        assert!(last.tick.wrapping_sub(first.tick) >= 1);
        let Motion::ObserverMove(next) = motion(&mut viewer).await else {
            panic!("expected final report");
        };
        (next, last.tick)
    } else {
        (last, first.tick)
    };
    #[cfg(feature = "test-hooks")]
    let previous = first.tick;
    assert!(last.tick.wrapping_sub(previous) >= 1);
    assert_eq!(
        (last.position, last.mode, last.speed),
        ([4.25, 0.0, 4.0], MoveMode::Stop, None)
    );

    bot.send(ClientMessage::Emote(Emote { action: 7 })).unwrap();
    for recipient in [&mut bot, &mut viewer] {
        assert!(
            matches!(recv_without_social_notices_or_clock(recipient).await.unwrap(), ServerMessage::EntityAction(value) if value.id == entry.entity && value.action == 7)
        );
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_wld_02_two_hundred_pinned_tls_bots_receive_only_nearby_entities() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("interest", "region_size = 8.0\nradius = 1\n")),
        ..Default::default()
    });
    let (_work, _, mut config, tls) = fixture(&release);
    config.worlds[0].capacity = 220;
    let accounts: Vec<_> = (0..200).map(|n| format!("Player{n:03}")).collect();
    seed(&config, &accounts.iter().map(String::as_str).collect::<Vec<_>>());
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let positions: Vec<_> = (0..200)
        .map(|n| [-28.0 + (n % 15) as f32 * 8.0, 0.0, 4.0 + (n / 15) as f32 * 8.0])
        .collect();
    let characters: Vec<_> = accounts
        .iter()
        .zip(&positions)
        .enumerate()
        .map(|(n, (account, &position))| setup(&db, account, &format!("Hero{n:03}"), 1, position))
        .collect();
    drop(db);
    let server = Server::start(config).await.unwrap();
    let mut bots = Vec::new();
    let mut ids = Vec::new();
    for (index, (account, character)) in accounts.iter().zip(characters).enumerate() {
        let mut bot = world(&server, tls.clone(), account).await;
        let enter = bot.select_character(character.0).await.unwrap();
        let arrivals = bot.zone_ready(enter.zone).await.unwrap();
        let expected = (0..index)
            .filter(|&old| nearby(positions[index], positions[old]))
            .map(|old| ids[old])
            .collect::<BTreeSet<_>>();
        assert_eq!(
            arrivals
                .entities
                .into_iter()
                .map(|spawn| spawn.id)
                .collect::<BTreeSet<_>>(),
            expected
        );
        bots.push(bot);
        ids.push(enter.entity);
    }
    for (n, bot) in bots.iter_mut().enumerate() {
        let expected = (n + 1..200)
            .filter(|&j| nearby(positions[n], positions[j]))
            .map(|j| ids[j])
            .collect::<BTreeSet<_>>();
        let mut seen = BTreeSet::new();
        for _ in 0..expected.len() {
            let message = timeout(WAIT, recv_without_social_notices_or_clock(bot))
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(message, ServerMessage::EntitySpawn(spawn) if seen.insert(spawn.id)));
        }
        assert_eq!(seen, expected, "observer {n}");
        // All joins have completed, so any extra spawn must precede this zone reply.
        zone_barrier(bot, ids[n], |message| !is_server_clock(message)).await;
    }
    server.shutdown().await.unwrap();
}

fn nearby(a: [f32; 3], b: [f32; 3]) -> bool {
    [0, 2]
        .into_iter()
        .all(|axis| ((a[axis] / 8.0).floor() - (b[axis] / 8.0).floor()).abs() <= 1.0)
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_arch_07_t_srv_04_slow_storage_and_per_tick_input_cap() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    config.worlds[0].tick_rate_hz = 10;
    config.limits.max_inputs_per_tick = 2;
    seed(&config, &["Player"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = setup(&db, "Player", "Walker", 1, [4.0, 0.0, 4.0]);
    drop(db);
    let delay = cs_storage::WriteDelayHandle::new(Duration::ZERO);
    let server = Server::start_with_write_delay(config, delay.clone())
        .await
        .unwrap();
    let (mut bot, entry) = enter(&server, tls, "Player", id).await;
    delay.set_delay(Duration::from_millis(500));
    let write = server
        .storage()
        .record_last_login(
            server
                .storage()
                .get_account_by_name("Player")
                .unwrap()
                .await
                .unwrap()
                .unwrap()
                .id,
            std::net::Ipv4Addr::LOCALHOST.into(),
        )
        .unwrap();
    let stats = || {
        server
            .zone_tick_stats()
            .into_iter()
            .find(|stat| stat.zone == entry.zone)
            .unwrap()
    };
    let before = stats();
    for sequence in 0..20 {
        bot.move_input(input(entry.position, sequence, MoveMode::Stop, None))
            .unwrap();
    }
    let progressing = async {
        loop {
            let after = stats();
            if after.ticks >= before.ticks + 2
                && after.dropped_inputs > before.dropped_inputs
                && after.input_overflow > before.input_overflow
            {
                break after;
            }
            sleep(Duration::from_millis(5)).await;
        }
    };
    let after = timeout(WAIT, async {
        tokio::select! {
            biased;
            after = progressing => after,
            result = write => panic!("storage write completed before the zone progressed: {result:?}"),
        }
    })
    .await
    .unwrap();
    assert!(after.worst < Duration::from_millis(100), "{after:?}");
    zone_barrier(&mut bot, entry.entity, |message| !is_server_clock(message)).await;
    delay.set_delay(Duration::ZERO);
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_msg_06_speed_factor_grace_and_untrusted_speed() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player", "Observer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = setup(&db, "Player", "Runner", 1, [4.0, 0.0, 4.0]);
    let observer = setup(&db, "Observer", "Watcher", 1, [4.0, 0.0, 5.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut viewer, _) = enter(&server, tls.clone(), "Observer", observer).await;
    let (mut bot, _) = enter(&server, tls, "Player", id).await;
    recv_without_social_notices_or_clock(&mut viewer).await.unwrap();
    assert!(server.set_character_speed_factor(WORLD, 1, id, 2.0).await);
    wait_for_ticks(&server, 1, 4).await;
    bot.move_input(input([5.75, 0.0, 4.0], 1, MoveMode::Run, Some(9.0)))
        .unwrap();
    assert!(matches!(motion(&mut viewer).await, Motion::ObserverMove(m) if m.speed == Some(9.0)));
    assert!(server.set_character_speed_factor(WORLD, 1, id, 1.0).await);
    wait_for_ticks(&server, 1, 5).await;
    bot.move_input(input([6.65, 0.0, 4.0], 2, MoveMode::Run, Some(9.0)))
        .unwrap();
    assert!(matches!(motion(&mut viewer).await, Motion::ObserverMove(m) if m.position[0] == 6.65));
    bot.move_input(input([40.0, 0.0, 4.0], 3, MoveMode::Walk, Some(100.0)))
        .unwrap();
    assert!(matches!(motion(&mut bot).await, Motion::Correction(m) if m.seq == 3 && m.position[0] == 6.65));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_wld_01_walkable_slope_and_standing_fall_over_tls() {
    let (release, gradient) = slope_release();
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player", "Observer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let slope = |x: f32| (x + 32.0) * gradient;
    let id = setup(&db, "Player", "SlopeRunner", 1, [4.0, slope(4.0) + 1.0, 6.0]);
    let observer = setup(&db, "Observer", "Watcher", 1, [4.0, slope(4.0), 5.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut viewer, _) = enter(&server, tls.clone(), "Observer", observer).await;
    let (mut bot, entry) = enter(&server, tls, "Player", id).await;
    recv_without_social_notices_or_clock(&mut viewer).await.unwrap();
    for (seq, point, mode) in [
        (0, [4.0, slope(4.0), 6.0], MoveMode::Stop),
        (1, [4.45, slope(4.45), 6.0], MoveMode::Run),
        (2, [4.0, slope(4.0), 6.0], MoveMode::Run),
        (3, [3.55, slope(3.55), 6.0], MoveMode::Stop),
    ] {
        wait_for_ticks(&server, 1, 2).await;
        bot.move_input(input(point, seq, mode, None)).unwrap();
        assert!(
            matches!(motion(&mut viewer).await, Motion::ObserverMove(m) if m.position == point && m.mode == mode)
        );
    }
    zone_barrier(&mut bot, entry.entity, |message| !is_server_clock(message)).await;
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_wld_12_suspect_kick_and_gm_turbo() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some((
            "move",
            "suspect_count = 2\nsuspect_grace = 0.05\nsuspect_kick = true\n",
        )),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player", "Operator"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let player = setup(&db, "Player", "Walker", 1, [4.0, 0.0, 4.0]);
    let gm = setup(&db, "Operator", "Operator", 1, [4.0, 0.0, 5.0]);
    let account = db.get_account_by_name("Operator").unwrap().unwrap();
    db.set_gm_level(account.id, cs_storage::GmLevel::GameMaster)
        .unwrap();
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut client, _) = enter(&server, tls.clone(), "Player", player).await;
    let (operator, _) = enter(&server, tls, "Operator", gm).await;
    recv_without_social_notices_or_clock(&mut client).await.unwrap();
    wait_for_ticks(&server, 1, 4).await;
    operator
        .move_input(input([12.0, 10.0, 5.0], 0, MoveMode::Run, Some(45.0)))
        .unwrap();
    assert!(matches!(motion(&mut client).await, Motion::ObserverMove(m) if m.position == [12.0, 10.0, 5.0]));
    client
        .move_input(input([4.0, 10.0, 4.0], 0, MoveMode::Stop, None))
        .unwrap();
    assert!(matches!(motion(&mut client).await, Motion::Correction(_)));
    wait_for_ticks(&server, 1, 2).await;
    client
        .move_input(input([4.0, 10.0, 4.0], 1, MoveMode::Stop, None))
        .unwrap();
    let result = timeout(WAIT, recv_without_social_notices_or_clock(&mut client))
        .await
        .unwrap();
    if matches!(result, Ok(ServerMessage::MoveCorrection(_))) {
        closed(&mut client, DisconnectReason::Kicked).await;
    } else {
        assert!(matches!(
            result,
            Err(cs_bot::BotError::Disconnected(DisconnectReason::Kicked))
        ));
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_wld_02_region_crossing_updates_both_sides_and_exit_reason() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("interest", "region_size = 8.0\nradius = 1\n")),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player", "West", "East"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = setup(&db, "Player", "Runner", 1, [7.9, 0.0, 6.0]);
    let west = setup(&db, "West", "WatcherWest", 1, [-2.0, 0.0, 5.0]);
    let east = setup(&db, "East", "WatcherEast", 1, [17.0, 0.0, 5.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut west, west_entry) = enter(&server, tls.clone(), "West", west).await;
    let (mut east, east_entry) = enter(&server, tls.clone(), "East", east).await;
    let (mut bot, entry) = enter(&server, tls, "Player", id).await;
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut west).await.unwrap(), ServerMessage::EntitySpawn(spawn) if spawn.id == entry.entity)
    );
    zone_barrier(&mut east, east_entry.entity, |message| !is_server_clock(message)).await;

    bot.move_input(input([8.3, 0.0, 6.0], 1, MoveMode::Walk, None))
        .unwrap();
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut bot).await.unwrap(), ServerMessage::EntityDespawn(d) if d.id == west_entry.entity && d.reason == EntityDespawnReason::OutOfRange)
    );
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut bot).await.unwrap(), ServerMessage::EntitySpawn(spawn) if spawn.id == east_entry.entity)
    );
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut west).await.unwrap(), ServerMessage::EntityDespawn(d) if d.id == entry.entity && d.reason == EntityDespawnReason::OutOfRange)
    );
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut east).await.unwrap(), ServerMessage::EntitySpawn(spawn) if spawn.id == entry.entity && spawn.position[0] == 8.3)
    );
    assert!(matches!(motion(&mut east).await, Motion::ObserverMove(m) if m.id == entry.entity));

    assert!(matches!(
        bot.logout().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(DisconnectReason::Other)
    ));
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut east).await.unwrap(), ServerMessage::EntityDespawn(d) if d.id == entry.entity && d.reason == EntityDespawnReason::Left)
    );
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn q_1473_entry_spawns_carry_enter_and_walking_into_range_none() {
    use cs_bot::proto::ArrivalKind;

    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("interest", "region_size = 8.0\nradius = 1\n")),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player", "West", "East"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = setup(&db, "Player", "Runner", 1, [7.9, 0.0, 6.0]);
    let west = setup(&db, "West", "WatcherWest", 1, [-2.0, 0.0, 5.0]);
    let east = setup(&db, "East", "WatcherEast", 1, [17.0, 0.0, 5.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut west, west_entry) = enter(&server, tls.clone(), "West", west).await;
    let (mut east, east_entry) = enter(&server, tls.clone(), "East", east).await;
    let (mut bot, entry) = enter(&server, tls, "Player", id).await;
    let ServerMessage::EntitySpawn(arrived) = recv_without_social_notices_or_clock(&mut west).await.unwrap()
    else {
        panic!("expected the newcomer's spawn");
    };
    assert_eq!(
        (arrived.id, arrived.arrival),
        (entry.entity, Some(ArrivalKind::Enter))
    );
    zone_barrier(&mut east, east_entry.entity, |message| !is_server_clock(message)).await;

    // Walking into range spawns both sides without an arrival.
    bot.move_input(input([8.3, 0.0, 6.0], 1, MoveMode::Walk, None))
        .unwrap();
    assert!(
        matches!(recv_without_social_notices_or_clock(&mut bot).await.unwrap(), ServerMessage::EntityDespawn(d) if d.id == west_entry.entity)
    );
    let ServerMessage::EntitySpawn(seen) = recv_without_social_notices_or_clock(&mut bot).await.unwrap()
    else {
        panic!("expected the east watcher's spawn");
    };
    assert_eq!((seen.id, seen.arrival), (east_entry.entity, None));
    let ServerMessage::EntitySpawn(walked) = recv_without_social_notices_or_clock(&mut east).await.unwrap()
    else {
        panic!("expected the runner's spawn");
    };
    assert_eq!((walked.id, walked.arrival), (entry.entity, None));
    server.shutdown().await.unwrap();
}

fn slope_release() -> (super::BuiltRelease, f32) {
    use cs_formats::terrain::{self, Cell, Header, LayerBlend, NO_TILE, Terrain};
    let gradient = 40.0_f32.to_radians().tan();
    let floor = Terrain {
        header: Header {
            samples_per_side: 33,
            cell_size: 4.0,
            origin: [-32.0, 0.0],
            layer_blend: LayerBlend::Add,
            colour_map_double_inset: false,
        },
        heights: (0..33 * 33)
            .map(|sample| (sample % 33) as f32 * 4.0 * gradient)
            .collect(),
        normals: None,
        cells: vec![
            Cell {
                tiles: [NO_TILE; 2],
                orientations: [0; 2],
                colour_map_cell: false
            };
            32 * 32
        ],
        tiles: None,
        colour_map: None,
        light_map: None,
        water: None,
    };
    let release = build_synthetic_release(ReleaseOverrides {
        replace_assets: BTreeMap::from([("terrain/synthetic.csterrain", terrain::write(&floor).unwrap())]),
        ..Default::default()
    });
    (release, gradient)
}

const MINUTE_REPORTS: u16 = 600;
const REPORT_MS: u64 = 100;
const TICK_MS: u64 = 50;
const MAX_JITTER_MS: u32 = 100;

struct MinuteRunner {
    bot: Bot,
    entry: EnterWorld,
    speed: f32,
    distance: f32,
}

impl MinuteRunner {
    fn report(&mut self, n: u16, gradient: f32) {
        self.distance += self.speed * Duration::from_millis(REPORT_MS).as_secs_f32();
        // Reverse direction on the slope and use the faster mode's speed for the final stop.
        let leg = self.distance % 48.0;
        let offset = leg.min(48.0 - leg);
        let [x, y, z] = self.entry.position;
        let mode = if n == MINUTE_REPORTS {
            MoveMode::Stop
        } else {
            MoveMode::Run
        };
        self.bot
            .move_input(input(
                [x + offset, y + offset * gradient, z],
                65530u16.wrapping_add(n),
                mode,
                Some(self.speed),
            ))
            .unwrap();
    }

    async fn check_for_corrections(&mut self) {
        zone_barrier(&mut self.bot, self.entry.entity, |message| {
            matches!(message, ServerMessage::MoveCorrection(_))
        })
        .await;
    }
}

async fn drive_for_minute(
    server: &Server,
    runners: &mut [MinuteRunner],
    gradient: f32,
    #[cfg(feature = "test-hooks")] expiring_id: CharId,
) {
    let period = Duration::from_millis(TICK_MS);
    let final_tick = (u64::from(MINUTE_REPORTS) * REPORT_MS + u64::from(MAX_JITTER_MS)).div_ceil(TICK_MS);
    let stats = || {
        server
            .zone_tick_stats()
            .into_iter()
            .find(|stats| stats.zone == 1)
            .unwrap()
    };
    let mut random = 347u32;
    let mut reports = (1..=MINUTE_REPORTS)
        .map(|n| {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let delay_ms = if (301..=304).contains(&n) {
                0
            } else {
                random % (MAX_JITTER_MS + 1)
            };
            // The report is generated every 100 ms and applied at the first tick
            // boundary at or after delivery. Equal delivery ticks preserve send order.
            (
                (u64::from(n) * REPORT_MS + u64::from(delay_ms)).div_ceil(TICK_MS),
                n,
            )
        })
        .peekable();

    // Tokio's timer wheel rounds deadlines up to whole milliseconds. Start just
    // past the rounding boundary and advance one period per completed zone tick.
    tokio::time::advance(Duration::from_millis(1)).await;
    for tick in 1..=final_tick {
        #[cfg(feature = "test-hooks")]
        {
            if tick == 603 {
                // Expire at 30.1 s. Reports at 30.2 and 30.3 s still cover buffed ground.
                assert!(
                    server
                        .set_character_speed_factor(WORLD, 1, expiring_id, 1.0)
                        .await
                );
            }
            if tick == 608 {
                runners[3].speed = 4.5;
            }
        }

        if reports.peek().is_some_and(|&(due, _)| due == tick) {
            while let Some((_, n)) = reports.next_if(|&(due, _)| due == tick) {
                for runner in &mut *runners {
                    runner.report(n, gradient);
                }
            }
            // Confirm the TLS session has queued all reports before their zone tick.
            // The barrier also drains any corrections from previous ticks.
            for runner in &mut *runners {
                runner.check_for_corrections().await;
            }
        }

        tokio::time::advance(period).await;
        while stats().ticks < tick {
            tokio::task::yield_now().await;
        }
    }

    for runner in runners {
        runner.check_for_corrections().await;
    }
    let stats = stats();
    assert_eq!(stats.ticks, final_tick);
    assert_eq!(stats.dropped_inputs, 0);
    assert_eq!(stats.input_overflow, 0);
}

#[tokio::test]
async fn t_wld_01_minute_of_jittered_loopback_reports_per_speed_scenario() {
    let (release, gradient) = slope_release();
    let (_work, _, mut config, tls) = fixture(&release);
    // The network token buckets use wall time. Allow the scripted reports and
    // barriers to arrive faster than real time while retaining the zone input cap.
    config.limits.rate_movement_burst = u32::from(MINUTE_REPORTS);
    config.limits.rate_combat_burst = u32::from(MINUTE_REPORTS) + 1;
    let scenarios = [
        ("Runner", 4.5),
        ("Operator", 45.0),
        #[cfg(feature = "test-hooks")]
        ("Buffed", 9.0),
        #[cfg(feature = "test-hooks")]
        ("Expiring", 9.0),
    ];
    seed(&config, &scenarios.map(|(name, _)| name));
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let floor = 36.0 * gradient;
    let ids: Vec<_> = scenarios
        .iter()
        .enumerate()
        .map(|(n, &(name, _))| setup(&db, name, name, 1, [4.0, floor, 20.0 + 8.0 * n as f32]))
        .collect();
    let operator = db.get_account_by_name("Operator").unwrap().unwrap();
    db.set_gm_level(operator.id, cs_storage::GmLevel::GameMaster)
        .unwrap();
    drop(db);

    // The blocking watchdog keeps Tokio from auto-advancing while awaiting TLS I/O
    // and bounds the test in real time even if a client or zone stops responding.
    let (done, wait_for_done) = std::sync::mpsc::channel();
    let mut watchdog = tokio::task::spawn_blocking(move || wait_for_done.recv_timeout(WAIT));
    tokio::time::pause();
    let run = async {
        let server = Server::start(config).await.unwrap();
        let mut runners = Vec::new();
        for ((account, speed), id) in scenarios.into_iter().zip(ids.iter().copied()) {
            let (bot, entry) = enter(&server, tls.clone(), account, id).await;
            runners.push(MinuteRunner {
                bot,
                entry,
                speed,
                distance: 0.0,
            });
        }
        #[cfg(feature = "test-hooks")]
        for id in &ids[2..] {
            assert!(server.set_character_speed_factor(WORLD, 1, *id, 2.0).await);
        }
        drive_for_minute(
            &server,
            &mut runners,
            gradient,
            #[cfg(feature = "test-hooks")]
            ids[3],
        )
        .await;
        tokio::time::resume();
        server.shutdown().await.unwrap();
    };
    tokio::select! {
        () = run => {}
        result = &mut watchdog => panic!("jittered loopback watchdog expired: {result:?}"),
    }
    done.send(()).unwrap();
    watchdog.await.unwrap().unwrap();
}

#[tokio::test]
async fn wld_010_five_second_load_does_not_grant_movement_distance() {
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([("zones/synthetic.cszsrv", WARPS)]),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = setup(&db, "Player", "Runner", 1, [20.0, 0.0, 4.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let mut bot = world(&server, tls, "Player").await;
    let selected = bot.select_character(id.0).await.unwrap();
    sleep(Duration::from_secs(5)).await;
    bot.zone_ready(selected.zone).await.unwrap();
    bot.move_input(input([34.0, 0.0, 4.0], 50, MoveMode::Run, None))
        .unwrap();
    assert!(
        matches!(motion(&mut bot).await, Motion::Correction(m) if m.seq == 50 && m.position == selected.position)
    );

    bot.move_input(input([20.4, 0.0, 4.0], 51, MoveMode::Walk, None))
        .unwrap();
    let Motion::ZoneChange(change) = motion(&mut bot).await else {
        panic!("expected the area warp")
    };
    sleep(Duration::from_secs(5)).await;
    bot.zone_ready(change.zone).await.unwrap();
    bot.move_input(input([38.0, 0.875, 24.0], 0, MoveMode::Run, None))
        .unwrap();
    assert!(
        matches!(motion(&mut bot).await, Motion::Correction(m) if m.seq == 0 && m.position == change.position)
    );
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn wld_010_live_movement_locks_and_gm_level_apply_without_reentry() {
    use cs_storage::GmLevel;
    // No `move.speed_grace` (Q-1592): each lock refuses the next move at once.
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("move", "speed_grace = 0.0\n")),
        ..ReleaseOverrides::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player", "Observer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = setup(&db, "Player", "Runner", 1, [4.0, 0.0, 4.0]);
    let observer = setup(&db, "Observer", "Watcher", 1, [4.0, 0.0, 5.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut viewer, _) = enter(&server, tls.clone(), "Observer", observer).await;
    let (mut bot, entry) = enter(&server, tls, "Player", id).await;
    assert!(matches!(
        recv_without_social_notices_or_clock(&mut viewer).await.unwrap(),
        ServerMessage::EntitySpawn(_)
    ));

    for bit in 0..3usize {
        let mut locks = [false; 3];
        locks[bit] = true;
        assert!(
            server
                .set_character_movement_locks_for_test(WORLD, 1, id, locks)
                .await
        );
        let seq = bit as u16;
        bot.move_input(input([4.2, 0.0, 4.0], seq, MoveMode::Walk, None))
            .unwrap();
        assert!(
            matches!(motion(&mut bot).await, Motion::Correction(m) if m.seq == seq && m.position == entry.position)
        );
    }
    assert!(
        server
            .set_character_movement_locks_for_test(WORLD, 1, id, [false; 3])
            .await
    );
    assert!(
        server
            .set_character_gm_level_for_test(WORLD, 1, id, GmLevel::GameMaster)
            .await
    );
    bot.move_input(input([4.2, 5.0, 4.0], 3, MoveMode::Walk, None))
        .unwrap();
    assert!(matches!(motion(&mut viewer).await, Motion::ObserverMove(m) if m.position == [4.2, 5.0, 4.0]));
    assert!(
        server
            .set_character_gm_level_for_test(WORLD, 1, id, GmLevel::Player)
            .await
    );
    // Demotion resets the GM speed factor, so the player is sent fresh stats first.
    assert!(matches!(
        timeout(WAIT, recv_without_social_notices_or_clock(&mut bot))
            .await
            .unwrap()
            .unwrap(),
        ServerMessage::SelfStats(_)
    ));
    bot.move_input(input([4.2, 6.0, 4.0], 4, MoveMode::Walk, None))
        .unwrap();
    assert!(
        matches!(motion(&mut bot).await, Motion::Correction(m) if m.seq == 4 && m.position == [4.2, 5.0, 4.0])
    );
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_wld_01_steady_speeder_is_logged_with_default_grace() {
    use std::fs::{File, read_to_string};
    use std::net::SocketAddr;
    use std::process::{Child, Stdio};
    use tokio::time::{Instant, interval_at};

    struct TestServer(Child);
    impl Drop for TestServer {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let release = build_synthetic_release(ReleaseOverrides::default());
    let (work, config_file, config, tls) = fixture(&release);
    seed(&config, &["Runner"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = setup(&db, "Runner", "Runner", 1, [4.0, 0.0, 20.0]);
    drop(db);
    let log = work.path().join("audit.log");
    let ready = work.path().join("server.ready");
    let mut process = TestServer(
        super::cmd_with_clean_env()
            .args(["run", "--config"])
            .arg(config_file)
            .arg("--ready-file")
            .arg(&ready)
            .stdout(Stdio::null())
            .stderr(File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let address: SocketAddr = timeout(WAIT, async {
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
    .unwrap_or_else(|_| panic!("{}", read_to_string(&log).unwrap()));
    let mut login = begin(address, tls.clone()).await;
    login.login("Runner", PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(WORLD).await.unwrap();
    let mut bot = connect(SocketAddr::new(address.ip(), ticket.port), tls).await;
    bot.hello(Hello {
        role: Role::World,
        ..hello()
    })
    .await
    .unwrap()
    .unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    let entry = bot.select_character(id.0).await.unwrap();
    bot.zone_ready(entry.zone).await.unwrap();
    let mut corrections = 0;
    let pace = Duration::from_millis(100);
    let started = Instant::now();
    let mut schedule = interval_at(started + pace, pace);
    for seq in 1..=145u16 {
        loop {
            tokio::select! {
                biased;
                _ = schedule.tick() => break,
                result = recv_without_social_notices_or_clock(&mut bot) => assert!(matches!(result.unwrap(), ServerMessage::MoveCorrection(_)), "unexpected motion answer"),
            }
            corrections += 1;
        }
        bot.move_input(input(
            [4.0 + f32::from(seq) * 0.585, 0.0, 20.0],
            seq,
            MoveMode::Run,
            Some(5.85),
        ))
        .unwrap();
        let logged = read_to_string(&log).unwrap().lines().any(|line| {
            line.contains("suspected speed hacking") && line.contains(&format!("character={id}"))
        });
        if logged {
            // WLD-012 with Q-369's defaults: `move.suspect_count` 5, within `move.window` (3 s) + 6 s of starting.
            assert!(corrections >= 5, "only {corrections} corrections");
            let elapsed = started.elapsed();
            assert!(
                elapsed <= Duration::from_secs(9),
                "suspect entry after {elapsed:?}"
            );
            return;
        }
    }
    panic!("no suspect audit after {corrections} corrections at 30% over run speed");
}

const NPC_SPAWNS: &str = r#"
format = 1
start = { position = [7.9, 0, 6], heading = 0 }
walk_grid = 'zones/npc.cswalk'

[[spawn]]
template = 7
position = [17, 9, 6]
heading = -0.25
count = 2
respawn = 20
move = 'path_loop'
path = [[18, 7], [17.5, 7.5]]
respawn_mode = 'once'
placement = 'first'
confine = [16, 5, 19, 8]
zone_object = 12
# SVD-010: written out at its default; a room n >= 1 would keep these copies out of the ordinary zone (ROM-002).
room = 0
marks = { phase = -1 }

[[spawn]]
template = 9
position = [19, 0, 20]
count = 10
objective = 5
war = 4

[[spawn]]
template = 8
area = { rect = [23.5, 23.75, 20.25, 20.25] }
count = 8
confine = [22, 20, 24, 24]

[[spawn]]
template = 8
area = { circle = [20, 19, 1.75] }
count = 8
respawn_mode = 'never'

[[spawn]]
template = 7
area = { rect = [31, 23, 29, 21] }

[[spawn]]
template = 8
position = [25, 20, 20]

[[spawn]]
template = 8
area = { rect = [26.25, 21.25, 26.75, 21.75] }

[[spawn]]
template = 8
area = { rect = [26.125, 21.75, 26.9375, 23.5] }
"#;

const NPC_TEMPLATES: &str = "
[[row]]
id = 7
name = 'npc.lookout'
kind = 'npc'
nation = 2
level = 13
zone_object = 4

[[row]]
id = 8
level = 8

[[row]]
id = 9
";

fn npc_grid() -> cs_formats::walk::WalkGrid {
    use cs_formats::walk::{Flags, WalkGrid};

    let cells = (0..32)
        .map(|cell| u8::from(cell % 4 != 3 || cell / 4 < 5))
        .collect();
    WalkGrid::new([16.0, 0.0], 4.0, 4, 8, Flags::default(), cells).unwrap()
}

fn npc_release() -> BuiltRelease {
    let mut zone = Zone::from_slice(&minimal_valid_zone_bytes()).unwrap();
    zone.header.sub_cell_size = 32.0;
    zone.faces = vec![Face {
        vertices: [[16.0, 0.75, 5.0], [16.0, 0.75, 8.0], [19.0, 0.75, 5.0]],
        wall: false,
        arrival: false,
    }];
    zone.grid.lists = GridLists::from_lists(&zone.grid.cell_types, 1, [vec![0]]).unwrap();
    build_synthetic_release(ReleaseOverrides {
        replace_assets: BTreeMap::from([("zones/synthetic.cszone", zone.to_bytes().unwrap())]),
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'interest', 'spawn', 'npc']\n",
            ),
            ("profile/interest.toml", "region_size = 8.0\nradius = 1\n"),
            ("profile/spawn.toml", "whole_metres = true\nmin_span = 0.75\n"),
            (
                "profile/npc.toml",
                "think_interval = 0.125\nactivity_region = 8\nactivity_refresh = 1\n",
            ),
            ("tables/npc_templates.toml", NPC_TEMPLATES),
            (
                "tables/npc_combat.csv",
                "id,hp_max,mp_max\n7,345,17\n8,75,0\n9,10,0\n",
            ),
            ("zones/synthetic.cszsrv", NPC_SPAWNS),
        ]),
        extra_assets: BTreeMap::from([(
            "zones/npc.cswalk",
            (
                cs_pack_core::AssetKind::Zone,
                cs_pack_core::Role::Server,
                npc_grid().to_bytes().unwrap(),
            ),
        )]),
        ..Default::default()
    })
}

#[derive(Clone, Default)]
struct SeedLog(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for SeedLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

async fn startup_npc_snapshot(
    release: &BuiltRelease,
    simulation_seed: Option<u64>,
) -> (EnterWorld, Vec<cs_bot::proto::EntitySpawn>, u64) {
    use tracing::instrument::WithSubscriber as _;

    let (_work, cfg_path, default_config, tls) = fixture(release);
    let config = if let Some(seed) = simulation_seed {
        let arg = std::ffi::OsString::from(format!("world.simulation_seed={seed}"));
        ServerConfig::load(Some(&cfg_path), &[&arg]).unwrap()
    } else {
        default_config
    };
    seed(&config, &["Player"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = setup(&db, "Player", "Watcher", 1, [20.0, 0.0, 15.0]);
    drop(db);
    let log = SeedLog::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .with_writer(move || writer.clone())
        .finish();
    let server = Server::start(config).with_subscriber(subscriber).await.unwrap();
    let logged_seed = {
        let bytes = log.0.lock().unwrap();
        let message = std::str::from_utf8(&bytes).unwrap();
        let mut seeds = message
            .lines()
            .filter(|line| line.contains("world simulation seed"));
        let seed = seeds.next().unwrap();
        assert!(seeds.next().is_none());
        assert!(seed.split_whitespace().any(|word| word == "world=1"));
        seed.split_whitespace()
            .find_map(|word| word.strip_prefix("seed="))
            .unwrap()
            .parse::<u64>()
            .unwrap()
    };
    let mut bot = world(&server, tls, "Player").await;
    let entry = bot.select_character(id.0).await.unwrap();
    let snapshot = bot.zone_ready(entry.zone).await.unwrap();
    assert_eq!(snapshot.entities.len(), snapshot.npcs().count());
    let entities = snapshot.npcs().cloned().collect();
    server.shutdown().await.unwrap();
    (entry, entities, logged_seed)
}

#[tokio::test]
async fn t_svd_03_t_wld_03_spawns_all_non_war_copies_in_file_order() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_svd_03_t_wld_03_spawns_all_non_war_copies_in_file_order"
    )) {
        return;
    }
    let (entry, spawns, _) = startup_npc_snapshot(&npc_release(), Some(8128)).await;
    let expected = std::iter::repeat_n(7, 2)
        .chain(std::iter::repeat_n(8, 16))
        .chain([7, 8, 8, 8]);
    assert!(spawns.iter().map(|spawn| spawn.template).eq(expected));
    // SVD-012: 10000 plus the index in file order; the player is below 10000.
    assert!(
        spawns
            .iter()
            .map(|spawn| spawn.id)
            .eq(10_000..10_000 + spawns.len() as u32)
    );
    assert!(entry.entity < 10_000);
    assert_eq!(spawns[0].position, [17.0, 0.75, 6.0]);
    assert_eq!(spawns[1].position, spawns[0].position);
    assert_eq!(spawns[0].heading, -0.25);
    assert!(
        spawns[2..]
            .iter()
            .all(|spawn| (0.0..std::f32::consts::TAU).contains(&spawn.heading))
    );
    assert_eq!(spawns[18].zone_object, None);

    for spawn in &spawns {
        use cs_bot::proto::EntityKind::{Monster, Npc};

        let expected = if spawn.template == 7 {
            (Npc, "", 2, 13) // MSG-009A: no literal name for a template NPC
        } else {
            (Monster, "", 0, 8)
        };
        assert_eq!(
            (spawn.kind, spawn.name.as_str(), spawn.nation, spawn.level),
            expected
        );
        assert_eq!((spawn.hp_pct, spawn.state), (100, 0));
        assert!(spawn.appearance.is_empty());
        assert!(spawn.equipment.is_empty());
        assert!(spawn.form.is_none());
        assert!(spawn.player.is_none());
        assert!(spawn.wear.is_none());
        assert!(spawn.social.is_none());
        assert!(spawn.standing.is_none());
        assert!(spawn.companion.is_none());
    }
}

#[tokio::test]
async fn t_wld_13_startup_rect_circle_path_and_fallback_placement() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_wld_13_startup_rect_circle_path_and_fallback_placement"
    )) {
        return;
    }
    let (_, spawns, _) = startup_npc_snapshot(&npc_release(), Some(8128)).await;
    let grid = npc_grid();
    for spawn in &spawns[2..10] {
        let [x, y, z] = spawn.position;
        assert!((22.0..=23.0).contains(&x));
        assert!((21.0..=23.0).contains(&z));
        assert_eq!([x.fract(), y, z.fract()], [0.0; 3]);
        assert!(grid.is_walkable([x, z]));
    }
    for spawn in &spawns[10..18] {
        let [x, y, z] = spawn.position;
        assert!((x - 20.0).hypot(z - 19.0) <= 1.75);
        assert_eq!(y, 0.0);
        assert!(grid.is_walkable([x, z]));
    }
    assert_eq!(spawns[0].position, [17.0, 0.75, 6.0]); // Path begins from its authored spawn point.
    assert!(!grid.is_walkable([31.0, 23.0]));
    assert_eq!(spawns[18].position, [31.0, 0.0, 23.0]); // All draws fail, keep first corner.
    assert_eq!(spawns[19].position, [25.0, 0.0, 20.0]); // Terrain replaces point's authored y.
    assert_eq!(spawns[20].position, [26.25, 0.0, 21.25]); // Span below min_span.
    // No whole metre on the x axis: x is drawn in its span as without `whole_metres` (Q-1552).
    let [x, y, z] = spawns[21].position;
    assert!((26.125..=26.9375).contains(&x) && x != 26.125, "{x}");
    assert!([22.0, 23.0].contains(&z) && y == 0.0, "{z} {y}");
}

#[tokio::test]
async fn t_wld_18_npc_startup_replays_with_configured_seed() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_wld_18_npc_startup_replays_with_configured_seed"
    )) {
        return;
    }
    let release = npc_release();
    let (_, first, drawn_seed) = startup_npc_snapshot(&release, None).await;
    let (_, replay, replay_seed) = startup_npc_snapshot(&release, Some(drawn_seed)).await;
    let (_, different, different_seed) = startup_npc_snapshot(&release, Some(drawn_seed ^ 1)).await;
    assert_eq!(drawn_seed, replay_seed);
    assert_eq!(drawn_seed ^ 1, different_seed);
    assert_eq!(first, replay);
    assert_ne!(
        first[10..18].iter().map(|npc| npc.position).collect::<Vec<_>>(),
        different[10..18]
            .iter()
            .map(|npc| npc.position)
            .collect::<Vec<_>>(),
    );
}

#[tokio::test]
async fn wld_002_npc_spawn_and_despawn_on_interest_boundary() {
    use cs_bot::proto::{AttackStart, AttackStop, EntityKind, RespawnRequest, Target, TargetHpRequest};

    let release = npc_release();
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Player"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = setup(&db, "Player", "Walker", 1, [7.9, 0.0, 6.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let mut bot = world(&server, tls, "Player").await;
    let enter = bot.select_character(id.0).await.unwrap();
    assert!(bot.zone_ready(enter.zone).await.unwrap().entities.is_empty());

    bot.move_input(input([8.1, 0.0, 6.0], 1, MoveMode::Walk, None))
        .unwrap();
    for expected in [10_000, 10_001] {
        let spawn = timeout(WAIT, bot.entity_spawn()).await.unwrap().unwrap();
        assert_eq!(
            (spawn.id, spawn.kind, spawn.zone_object),
            (expected, EntityKind::Npc, Some(12))
        );
        // MSG-009A: a template NPC's name is never its string ID (template 7 has `npc.lookout`).
        assert_eq!(spawn.name, "", "template {} sent a name", spawn.template);
    }
    for message in [
        ClientMessage::Target(Target { target: None }),
        ClientMessage::AttackStart(AttackStart { target: u32::MAX }),
        ClientMessage::AttackStop(AttackStop {}),
        ClientMessage::TargetHpRequest(TargetHpRequest { target: u32::MAX }),
        ClientMessage::RespawnRequest(RespawnRequest {}),
    ] {
        bot.send(message).unwrap();
    }
    // A succeeding world command confirms combat traffic did not close the session.
    bot.move_input(input([7.9, 0.0, 6.0], 2, MoveMode::Walk, None))
        .unwrap();
    for expected in [10_000, 10_001] {
        let despawn = timeout(WAIT, bot.entity_despawn()).await.unwrap().unwrap();
        assert_eq!(
            (despawn.id, despawn.reason),
            (expected, EntityDespawnReason::OutOfRange)
        );
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn chat_gm_invisible_mover_sees_player_and_npcs_without_being_spawned() {
    use cs_bot::proto::EntityKind;
    use cs_storage::GmLevel;

    let release = npc_release();
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Walker", "Watcher", "Helper"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    for (name, level) in [("Walker", GmLevel::GameMaster), ("Helper", GmLevel::Helper)] {
        let account = db.get_account_by_name(name).unwrap().unwrap();
        db.set_gm_level(account.id, level).unwrap();
    }
    let walker = setup(&db, "Walker", "Walker", 1, [7.9, 0.0, 6.0]);
    let watcher = setup(&db, "Watcher", "Watcher", 1, [17.5, 0.0, 6.0]);
    let helper = setup(&db, "Helper", "Helper", 1, [17.5, 0.0, 7.0]);
    drop(db);

    let server = Server::start(config).await.unwrap();
    let (mut watcher, player) = enter(&server, tls.clone(), "Watcher", watcher).await;
    let (mut helper, helper_entry) = enter(&server, tls.clone(), "Helper", helper).await;
    let mut gm = world(&server, tls, "Walker").await;
    let gm_entry = gm.select_character(walker.0).await.unwrap();
    assert!(gm.zone_ready(gm_entry.zone).await.unwrap().entities.is_empty());

    gm.gm_command("invisible on").unwrap();
    timeout(WAIT, async {
        loop {
            if let ServerMessage::GmResult(result) = gm.recv_without_social_notices().await.unwrap() {
                assert!(result.ok, "{result:?}");
                break;
            }
        }
    })
    .await
    .unwrap();

    gm.move_input(input([8.1, 0.0, 6.0], 1, MoveMode::Walk, None))
        .unwrap();
    let expected = BTreeMap::from([
        (1, EntityKind::Npc),
        (2, EntityKind::Npc),
        (player.entity, EntityKind::Player),
        (helper_entry.entity, EntityKind::Player),
    ]);
    let seen = timeout(WAIT, async {
        let mut seen = BTreeMap::new();
        while seen.len() < expected.len() {
            match gm.recv_without_social_notices().await.unwrap() {
                ServerMessage::EntitySpawn(spawn) => {
                    assert!(seen.insert(spawn.id, spawn.kind).is_none());
                }
                ServerMessage::MoveCorrection(correction) => panic!("GM move was corrected: {correction:?}"),
                _ => {}
            }
        }
        seen
    })
    .await
    .unwrap();
    assert_eq!(seen, expected);

    async fn receive_gm(bot: &mut Bot, entity: cs_bot::proto::EntityId) -> cs_bot::proto::EntitySpawn {
        loop {
            if let ServerMessage::EntitySpawn(spawn) = bot.recv_without_social_notices().await.unwrap()
                && spawn.id == entity
            {
                return spawn;
            }
        }
    }
    let visible = timeout(WAIT, receive_gm(&mut helper, gm_entry.entity))
        .await
        .unwrap();
    assert_eq!(visible.position, [8.1, 0.0, 6.0]);
    assert!(
        timeout(
            Duration::from_millis(100),
            receive_gm(&mut watcher, gm_entry.entity)
        )
        .await
        .is_err()
    );

    #[cfg(unix)]
    {
        super::chat_gm_network::set_live_gm(&server, "Walker", GmLevel::Player).await;
        let revealed = timeout(WAIT, receive_gm(&mut watcher, gm_entry.entity))
            .await
            .unwrap();
        assert_eq!(revealed.position, visible.position);
    }
    server.shutdown().await.unwrap();
}

#[path = "combat.rs"]
mod combat;

#[cfg(feature = "test-hooks")]
#[path = "replay.rs"]
mod replay;

#[cfg(feature = "test-hooks")]
#[path = "npc_ai.rs"]
mod npc_ai;

#[cfg(feature = "test-hooks")]
#[path = "death.rs"]
mod death;

#[path = "ground.rs"]
mod ground;

#[path = "helper.rs"]
mod helper;

#[cfg(feature = "test-hooks")]
#[path = "service.rs"]
mod service;

#[cfg(feature = "test-hooks")]
#[path = "skills_cast.rs"]
mod skills_cast;

#[path = "dialogues.rs"]
mod dialogues;

#[path = "clans.rs"]
pub(super) mod clans;

#[path = "war.rs"]
pub(crate) mod war;

#[path = "quests.rs"]
mod quests;

#[path = "social.rs"]
mod social;

#[cfg(feature = "test-hooks")]
mod item_extras;
