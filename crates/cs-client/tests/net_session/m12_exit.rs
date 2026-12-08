//! T-WKC-10 records two client HUDs during T-WAR-14's scripted war.

use std::{collections::BTreeMap, time::Duration};

use cs_bot::{Bot, proto as p};
use cs_client::{
    front::{FrontRuntime, Screen},
    session::{
        messages::{ClientMessage as C, EntityId, MoveMode, ServerMessage as S, state_bits},
        war::WarPhase,
    },
};
use cs_engine::assets::ReleaseProfile;
use cs_formats::zone::Zone;
use cs_platform::{
    clock::ManualClock,
    input::{ButtonState, CursorPosition, InputEvent, KeyCode, MouseButton},
};
use cs_profile::ProfileSource;
use cs_render::{
    hud::world_text::View,
    shading::{Camera, Vec3},
};
use cs_server::server::Server;
use cs_ui::windows::UiWindow;
use cs_world::entities::Kind;
use tokio::time::timeout;

use super::{
    fixture::{WAIT, WORLD, server_config},
    harness::{LiveSession, Presentation, VIEWPORT, step_until},
    release::ground,
};

#[path = "m12_exit/fixture.rs"]
mod fixture;
use fixture::{HOME, Player, client_content, gm_command, join_bot, wait_for_bot, warp_bot, wave_a3};

const WAR: u16 = 7;
const ARENA: u16 = 2;
const START: i64 = 1_780_000_000;
const SEED: u64 = 0x14_2026;
const TEAM_SIZE: usize = 24;
const CAP: usize = 12;
const AMBER: usize = 0;
const BIRCH: usize = TEAM_SIZE;
const CLIENT_SEATS: [usize; 2] = [AMBER, BIRCH];
const BIRCH_ATTACKER: usize = BIRCH + 1;
const KILLS: [(usize, usize); 3] = [(AMBER, BIRCH), (BIRCH_ATTACKER, 2), (AMBER, BIRCH + 2)];
const MONUMENTS: [(usize, u8, u8); 4] = [
    (AMBER, 5, 1),
    (BIRCH_ATTACKER, 6, 2),
    (AMBER, 7, 1),
    (BIRCH_ATTACKER, 8, 2),
];
const KEEPERS: [(usize, u8); 3] = [(BIRCH_ATTACKER, 1), (AMBER, 3), (AMBER, 4)];

fn window<'a>(front: &'a FrontRuntime, name: &str) -> Option<&'a UiWindow> {
    front
        .ui
        .windows
        .visible()
        .find_map(|(_, window)| (window.name() == name).then_some(window))
}

fn control<'a>(front: &'a FrontRuntime, name: &str, id: &str) -> Option<&'a str> {
    let tree = &window(front, name)?.tree;
    let node = tree.find(id.split('/'))?;
    tree.is_visible(node)
        .then(|| tree.node(node)?.text.as_deref())
        .flatten()
}

fn click(client: &mut LiveSession<'_>, name: &str, id: &str) {
    let tree = &window(&client.front, name)
        .unwrap_or_else(|| panic!("{name} is hidden"))
        .tree;
    let [l, t, r, b] = tree.node(tree.find(id.split('/')).unwrap()).unwrap().rect;
    let position = CursorPosition {
        x: f64::from(l + r) * 0.5,
        y: f64::from(t + b) * 0.5,
    };
    client.front.queue_input(InputEvent::CursorMoved(position));
    for state in [ButtonState::Pressed, ButtonState::Released] {
        client.front.queue_input(InputEvent::MouseButton {
            state,
            position,
            button: MouseButton::Left,
            synthetic: false,
        });
        client.step();
    }
}

#[derive(Default)]
struct Log {
    lines: Vec<String>,
    notice: Option<String>,
    owners: BTreeMap<u8, u8>,
    score: Option<String>,
    points: Option<String>,
}

impl Log {
    fn notice(&mut self, front: &FrontRuntime) {
        let notice = window(front, "top_notice").and_then(|_| front.hud()?.top_notice_text());
        if self.notice.as_deref() != notice {
            self.notice = notice.map(str::to_owned);
            if let Some(notice) = notice {
                self.lines.push(format!("Notice {notice}"));
            }
        }
    }

    fn status(&mut self, front: &FrontRuntime) {
        let owners = window(front, "minimap")
            .map(|_| front.war_minimap_owners())
            .unwrap_or_default();
        if owners != self.owners {
            self.lines.push(format!(
                "Owners {}",
                owners
                    .iter()
                    .map(|(index, owner)| format!("{index}={owner}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
            self.owners = owners;
        }
        let score = ["score_one", "score_two"]
            .map(|id| control(front, "minimap", id))
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .map(|values| values.join(" / "));
        if let Some(value) = score.as_ref().filter(|value| Some(*value) != self.score.as_ref()) {
            self.lines.push(format!("Score {value}"));
        }
        self.score = score;
        let points = control(front, "status_page", "points");
        if let Some(points) = points.filter(|value| Some(*value) != self.points.as_deref()) {
            self.lines.push(points.to_owned());
        }
        self.points = points.map(str::to_owned);
    }

    fn timer(&mut self, front: &FrontRuntime) {
        let timer = control(front, "war_timer", "str_time").unwrap_or("hidden");
        self.lines.push(format!("war_timer {timer}"));
    }

    fn plate(&mut self, front: &mut FrontRuntime, id: EntityId) {
        let camera = Camera::perspective(
            Vec3::new(4.0, 1.0, 1.0),
            Vec3::new(4.0, 1.0, 4.0),
            Vec3::Y,
            1.0,
            4.0 / 3.0,
            0.1,
            100.0,
        )
        .unwrap();
        let labels = front.world_labels(View::new(camera, VIEWPORT), |_| None);
        let plate = labels.iter().find(|label| label.entity == id).unwrap();
        let name = plate.lines.first().unwrap().text.as_str();
        let icons = plate
            .name_symbols
            .iter()
            .map(|symbol| symbol.asset.as_str())
            .collect::<Vec<_>>();
        self.lines.push(format!("Plate {name} [{}]", icons.join(", ")));
    }
}

struct Exercise<'a, 'b> {
    clients: [&'a mut LiveSession<'b>; 2],
    logs: [Log; 2],
    clock: ManualClock,
}

impl Exercise<'_, '_> {
    async fn wait(&mut self, stage: &str, ready: impl Fn(usize, &LiveSession<'_>) -> bool) {
        step_until(&mut self.clients, stage, |clients| {
            clients.iter().enumerate().all(|(i, client)| ready(i, client))
        })
        .await;
    }

    fn cursors(&self) -> [usize; 2] {
        self.clients.each_ref().map(|client| client.received.len())
    }

    async fn since(&mut self, stage: &str, cursors: [usize; 2], ready: impl Fn(usize, &S) -> bool) {
        self.wait(stage, |i, client| {
            client
                .received
                .iter()
                .skip(*cursors.get(i).unwrap())
                .any(|msg| ready(i, msg))
        })
        .await;
    }

    async fn client_since(&mut self, seat: usize, stage: &str, cursor: usize, ready: impl Fn(&S) -> bool) {
        self.wait(stage, |i, client| {
            i != seat || client.received.iter().skip(cursor).any(&ready)
        })
        .await;
    }

    fn notices(&mut self) {
        // Sample each opaque notice in the FIFO queue, even when packets arrive in one frame.
        for _ in 0..100 {
            for (log, client) in self.logs.iter_mut().zip(&mut self.clients) {
                client.step();
                log.notice(&client.front);
            }
            if self
                .clients
                .iter()
                .all(|client| window(&client.front, "top_notice").is_none())
            {
                return;
            }
            self.clock.advance(Duration::from_millis(10));
        }
        panic!("war notice queue did not drain");
    }

    fn status(&mut self) {
        for (log, client) in self.logs.iter_mut().zip(&self.clients) {
            log.status(&client.front);
        }
    }

    fn timer(&mut self) {
        for (log, client) in self.logs.iter_mut().zip(&mut self.clients) {
            client.step();
            log.timer(&client.front);
        }
    }

    fn entity(&self, matches: impl Fn(&cs_world::entities::Entity) -> bool) -> EntityId {
        self.clients[0]
            .front
            .world_entities()
            .unwrap()
            .entities()
            .find(|entity| matches(entity))
            .unwrap()
            .id
    }

    fn npc(&self, index: u8) -> EntityId {
        self.entity(|entity| entity.template == u32::from(index) && entity.kind != Kind::Player)
    }

    async fn attack(&mut self, attacker: usize, target: EntityId, bots: &[Option<Bot>]) {
        let cursors = self.cursors();
        if attacker == AMBER {
            self.clients[0]
                .front
                .send_world(C::AttackStart { target })
                .unwrap();
        } else {
            bots.get(attacker)
                .and_then(Option::as_ref)
                .unwrap()
                .attack_start(target)
                .unwrap();
        }
        self.since(
            "scripted death",
            cursors,
            |_, msg| matches!(msg, S::Death { id, .. } if *id == target),
        )
        .await;
        if attacker == AMBER {
            self.clients[0].front.send_world(C::AttackStop).unwrap();
        } else {
            bots.get(attacker)
                .and_then(Option::as_ref)
                .unwrap()
                .attack_stop()
                .unwrap();
        }
    }

    async fn kill(&mut self, killer: usize, victim: usize, players: &[Player], bots: &[Option<Bot>]) {
        let cursors = self.cursors();
        let name = &players.get(victim).unwrap().name;
        let target = self.entity(|entity| entity.kind == Kind::Player && &entity.name == name);
        self.attack(killer, target, bots).await;
        self.wait("standing after the kill", |i, client| {
            let player = *CLIENT_SEATS.get(i).unwrap();
            (player != killer && player != victim)
                || client.received.iter().skip(*cursors.get(i).unwrap()).any(
                    |msg| matches!(msg, S::SelfStats { stats, .. } if stats.iter().any(|stat| stat.id == 80)),
                )
        })
        .await;
        if victim == BIRCH {
            self.client_since(1, "commander death", cursors[1], |msg| {
                is_notice(msg, "war14.commander_killed")
            })
            .await;
        }
        self.status();
        self.notices();
    }

    async fn destroy(&mut self, attacker: usize, index: u8, owner: u8, bots: &[Option<Bot>]) {
        let cursors = self.cursors();
        self.attack(attacker, self.npc(index), bots).await;
        self.since("objective changed", cursors, |_, msg| {
            matches!(msg, S::WarObjectiveChange { war: WAR, index: changed, owner: nation } if (*changed, *nation) == (index, owner))
        }).await;
        if owner != 0 {
            self.since("monument score", cursors, |_, msg| {
                matches!(msg, S::WarScore { war: WAR, .. })
            })
            .await;
            self.since("monument respawn with captured owner", cursors, |_, msg| {
                matches!(msg, S::EntitySpawn { template, nation, .. } if (*template, *nation) == (u32::from(index), owner))
            }).await;
        } else {
            self.since("keeper notice", cursors, |_, msg| is_notice(msg, "war14.keeper"))
                .await;
        }
        self.status();
        // The final keeper produces victory and closing in the same scripted second.
        if index != 4 {
            self.notices();
        }
    }

    async fn capture_flag(&mut self) {
        let flag = self.npc(9);
        let gate = self.npc(10);
        for id in [flag, gate] {
            assert_ne!(self.clients[0].entity(id).state & state_bits::OPEN, 0);
        }
        let cursors = self.cursors();
        self.clients[0]
            .front
            .send_world(C::Interact { target: flag })
            .unwrap();
        self.since("flag capture closes the gate", cursors, |_, msg| {
            matches!(msg, S::EntityState { id, state, .. } if *id == gate && state & state_bits::OPEN == 0)
        }).await;
        self.since("flag capture scores", cursors, |_, msg| {
            matches!(msg, S::WarScore { war: WAR, .. })
        })
        .await;
        self.status();
        self.notices();

        assert_eq!(self.clients[0].entity(flag).state & state_bits::OPEN, 0);
        let cursor = self.clients[0].received.len();
        self.clients[0]
            .front
            .send_world(C::Interact { target: flag })
            .unwrap();
        self.client_since(0, "flag cannot be captured twice", cursor, |msg| {
            matches!(
                msg,
                S::ObjectResult {
                    event_id: 109,
                    code: cs_client::session::npc::ObjectCode::NotAllowed,
                    ..
                }
            )
        })
        .await;

        let cursor = self.clients[0].received.len();
        self.clients[0]
            .front
            .send_world(C::MoveInput {
                seq: 1,
                tick: u32::MAX,
                position: [4.5, 0.0, 4.0],
                heading: 0.0,
                mode: MoveMode::Walk,
                speed: None,
            })
            .unwrap();
        self.client_since(0, "closed gate blocks movement", cursor, |msg| {
            matches!(msg, S::MoveCorrection { seq: 1, .. })
        })
        .await;
    }

    async fn enter_arena(&mut self, seat: usize) {
        let client = self.clients.get_mut(seat).unwrap();
        let cursor = client.received.len();
        client.front.send_world(C::ObjectUse { event_id: 1 }).unwrap();
        self.wait("war zone entered with timer and score", |i, client| {
            if i != seat {
                return true;
            }
            let mut messages = client.received.iter().skip(cursor);
            let entered = messages
                .clone()
                .position(|msg| matches!(msg, S::ZoneEntered { zone: ARENA }));
            let timer = messages.clone().position(|msg| {
                matches!(
                    msg,
                    S::Timer {
                        slot: 0,
                        kind: 1,
                        seconds: Some(599),
                        ..
                    }
                )
            });
            matches!((entered, timer), (Some(entered), Some(timer)) if entered < timer)
                && messages.any(|msg| matches!(msg, S::WarScore { war: WAR, .. }))
                && client.front.screen() == Screen::World
        })
        .await;
    }

    fn open_hud(&mut self, zone: &Zone) {
        for client in &mut self.clients {
            client.front.update_hud_zone(ARENA, zone, [4.0, 1.0, 4.0]);
            let windows = &mut client.front.ui.windows;
            let status = windows.create("status", 1).unwrap();
            windows.show(status, true);
            client.step();
            if window(&client.front, "minimap").is_none() {
                for state in [ButtonState::Pressed, ButtonState::Released] {
                    client.letter(KeyCode::KeyM, state);
                    client.step();
                }
            }
            click(client, "minimap", "war_toggle");
        }
        self.status();
    }
}

fn is_notice(message: &S, key: &str) -> bool {
    matches!(message, S::Notice { text: Some(text), .. } if text.as_str() == key)
}

#[tokio::test]
async fn t_wkc_10_two_clients_record_scripted_war() {
    let (dir, mut config) = server_config();
    fixture::package(&config.content.path);
    config.login.password_hash.memory_kib = 1024;
    config.worlds[0].simulation_seed = Some(SEED);
    config.worlds[0].outbound_capacity = 4096;
    config.limits.max_connections_per_ip = 220;
    config.limits.new_connections_per_ip_per_minute = 420;
    config.limits.rate_gm_burst = 32;
    let utc = config.war.set_clock_for_test(START);
    let (tls, bot_tls) = fixture::tls(dir.path(), &mut config);
    let (admin, players) = fixture::roster(&config);

    let server = Server::start(config).await.unwrap();
    let release = ReleaseProfile(&server.content().resolver);
    let presentation = Presentation::new();
    let content = client_content(&release);
    let terrain = ground(&release, &content, ARENA);
    let zone = Zone::from_slice(&release.read("zones/synthetic.cszone", usize::MAX).unwrap()).unwrap();
    let clock = ManualClock::at(Duration::ZERO);
    let enter = |content, account| {
        LiveSession::enter_with_transport(
            &server,
            content,
            &presentation,
            Some(&terrain),
            account,
            None,
            (tls.clone(), Box::new(clock.clone())),
        )
    };
    let mut gm = join_bot(&server, bot_tls.clone(), &admin).await;
    let mut a = enter(content, &players[AMBER].name).await;
    let mut bots = vec![None];
    for player in &players[AMBER + 1..BIRCH] {
        bots.push(Some(join_bot(&server, bot_tls.clone(), player).await));
    }
    let mut b = enter(client_content(&release), &players[BIRCH].name).await;
    bots.push(None);
    for player in &players[BIRCH + 1..] {
        bots.push(Some(join_bot(&server, bot_tls.clone(), player).await));
    }
    for (client, player) in [(&a, &players[AMBER]), (&b, &players[BIRCH])] {
        assert!(
            client
                .received
                .iter()
                .any(|msg| { matches!(msg, S::ZoneEntered { zone } if *zone == player.home()) })
        );
    }
    let mut war = Exercise {
        clients: [&mut a, &mut b],
        logs: Default::default(),
        clock,
    };

    for (chief, clan) in [(AMBER, "Amber"), (BIRCH, "Birch")] {
        let founder = bots[chief + 1].as_mut().unwrap();
        founder.confirm_social_clan_create(clan.into()).unwrap();
        let result = wait_for_bot(founder, "clan creation", |msg| {
            matches!(msg, p::ServerMessage::SocialResult(result) if result.action == p::SocialAction::ClanCreate)
        }).await;
        assert!(matches!(result, p::ServerMessage::SocialResult(result) if result.code == p::SocialCode::Ok));
        let name = &players[chief].name;
        gm_command(&mut gm, &format!("clan add {clan} {name} 2")).await;
        gm_command(&mut gm, &format!("clan chief {clan} {name}")).await;
    }
    gm_command(&mut gm, "ranking compute 1").await;

    gm_command(&mut gm, "war open 7 10").await;
    war.wait("war opens for ten minutes", |_, client| {
        client.received.iter().any(|msg| {
            matches!(
                msg,
                S::WarState {
                    war: WAR,
                    state: WarPhase::Open,
                    seconds: Some(600),
                    ..
                }
            )
        }) && client.received.iter().any(|msg| is_notice(msg, "war14.opened"))
    })
    .await;
    war.notices();

    // The arena timer is first sent after admission, one second after the 600-second open state.
    utc.set(START + 1);
    war.clock.set(Duration::from_secs(1));
    for (index, bot) in bots.iter_mut().enumerate() {
        if let Some(bot) = bot {
            bot.object_use(p::ObjectUse { event_id: 1 }).unwrap();
            warp_bot(bot, &players[index].name, ARENA, index % TEAM_SIZE < CAP).await;
            for client in &mut war.clients {
                client.step();
            }
        } else {
            war.enter_arena(usize::from(index == BIRCH)).await;
        }
    }
    war.open_hud(&zone);
    war.timer();

    gm_command(&mut gm, "war commanders 7").await;
    let commanders = war.clients.each_ref().map(|client| client.own());
    war.wait("commander social update and notice", |i, client| {
        client
            .front
            .world_entities()
            .unwrap()
            .get(commanders[1 - i])
            .and_then(|entity| entity.social.as_ref()?.clan.as_ref())
            .is_some_and(|clan| clan.duty == 3)
            && client
                .received
                .iter()
                .any(|msg| is_notice(msg, "war14.commanders"))
    })
    .await;
    for (i, (log, client)) in war.logs.iter_mut().zip(&mut war.clients).enumerate() {
        log.plate(&mut client.front, commanders[1 - i]);
    }
    war.notices();

    utc.set(START + 2);
    war.clock.set(Duration::from_secs(2));
    war.timer();
    for (killer, victim) in KILLS {
        war.kill(killer, victim, &players, &bots).await;
    }
    for (attacker, index, owner) in MONUMENTS {
        war.destroy(attacker, index, owner, &bots).await;
    }
    war.capture_flag().await;
    for (attacker, index) in KEEPERS {
        war.destroy(attacker, index, 0, &bots).await;
    }

    war.wait("victory and closing clear the timer", |_, client| {
        client.received.iter().any(|msg| {
            matches!(
                msg,
                S::WarState {
                    war: WAR,
                    state: WarPhase::Closing,
                    winner: Some(1),
                    ..
                }
            )
        }) && client
            .received
            .iter()
            .any(|msg| matches!(msg, S::Timer { slot: 0, kind: 0, .. }))
            && client.received.iter().any(|msg| is_notice(msg, "war14.closing"))
    })
    .await;
    war.timer();
    war.notices();

    for (at, keys) in [(20, ["war14.won", "war14.lost"]), (50, ["war14.banish"; 2])] {
        utc.set(START + at);
        let cursors = war.cursors();
        war.since("scheduled closing notice", cursors, |i, msg| {
            is_notice(msg, keys[i])
        })
        .await;
        war.notices();
    }

    utc.set(START + 62);
    let homes = [players[AMBER].home(), players[BIRCH].home()];
    let cursors = war.cursors();
    war.since("banishment warps both clients home", cursors, |i, msg| {
        matches!(msg, S::ZoneChange { zone, position, .. } if (*zone, *position) == (homes[i], HOME))
    }).await;
    war.since(
        "both clients enter their home zone",
        cursors,
        |i, msg| matches!(msg, S::ZoneEntered { zone } if *zone == homes[i]),
    )
    .await;
    for (index, bot) in bots
        .iter_mut()
        .enumerate()
        .filter(|(index, _)| index % TEAM_SIZE < CAP)
    {
        if let Some(bot) = bot {
            warp_bot(bot, "banishment", players[index].home(), true).await;
        }
    }
    war.wait("reward after banishment", |i, client| {
        client.front.hud().unwrap().item_core().copy.money == [1_000, 0][i]
    })
    .await;
    let clans = server.clans(WORLD).unwrap();
    for chief in [AMBER, BIRCH] {
        assert_eq!(clans.membership(players[chief].id).unwrap().duty, 1);
    }

    utc.set(START + 122);
    war.wait("war closed", |_, client| {
        client.received.iter().any(|msg| {
            matches!(
                msg,
                S::WarState {
                    war: WAR,
                    state: WarPhase::Closed,
                    ..
                }
            )
        })
    })
    .await;
    war.notices();

    let actual = war.logs.map(|log| log.lines.join("\n"));
    let expected = [
        include_str!("m12_exit/expected_a.log").trim_end(),
        include_str!("m12_exit/expected_b.log").trim_end(),
    ];
    assert_eq!(
        actual.each_ref().map(String::as_str),
        expected,
        "T-WKC-10 frame log mismatch\n\nAmber actual:\n{}\n\nBirch actual:\n{}",
        actual[0],
        actual[1],
    );

    drop((a, b, gm, bots));
    timeout(WAIT, server.shutdown()).await.unwrap().unwrap();
}
