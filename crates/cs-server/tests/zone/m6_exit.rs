#![allow(
    clippy::panic,
    reason = "report invalid release inputs and unexpected packets"
)]

use std::env;
use std::path::{Path, PathBuf};

use cs_bot::{
    Bot, BotTls,
    proto::{
        ChatChannel, ChatSend, ClientMessage, Death, EnterWorld, EntityId, EntityKind, GmResult, MoveInput,
        MoveMode, PROTOCOL_VERSION, Platform, Respawn, Role, ServerMessage, ZoneReady,
        entity_state_bits::{DEAD, PROTECTED},
    },
};
use cs_profile::ProfileValue;
use cs_server::data::NpcKind;
use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply, Server};
use cs_storage::{CharacterState, GmLevel, NewCharacter, ZoneId};
use tokio::time::timeout;

use super::login_network::{PASSWORD, connect, fixture};
use super::network_support::recv_without_server_clock;
use super::{BuiltRelease, ReleaseOverrides, build_synthetic_release};
use std::collections::BTreeMap;
use std::time::Duration;

const WORLD: u16 = 1;
const SEED: u64 = 637_019;
use super::WAIT;
const BOT: &str = "ExitWalker";
const HELPER: &str = "ExitHelper";
const SAY: &str = "Back on my feet.";
const START: [f32; 3] = [12.0, 0.0, 12.0];

fn synthetic_release() -> BuiltRelease {
    let zone = r#"
format = 1
start = { position = [12.0, 0.0, 12.0], heading = 0.75 }
[[spawn]]
template = 1
position = [20.0, 0.0, 12.0]
move = "stand"
"#;
    let templates = r#"
[[row]]
id = 1
kind = "monster"
nation = 2
[[row]]
id = 2
kind = "monster"
nation = 2
level = 80
"#;
    let combat = r#"
[[row]]
id = 1
hp_max = 300
aggression = "passive"
idle_time = 0.1
attack_interval = 0.5
[[row]]
id = 2
hp_max = 1000
aggression = "aggressive"
search_range = 10.0
idle_time = 0.1
attack_interval = 0.5
"#;
    let rules = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function(attacker, target, action, rng)
        local hp = if attacker.kind == "player" then rng:rand(8, 12)
            elseif attacker.template.id == 2 then 1000 else 1
        return {hp = hp, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
}
"#;
    build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name = 'synthetic'
version = '1.0.0'
profile_api = '1.0'
[parts]
values = ['looks', 'respawn']",
            ),
            (
                "profile/respawn.toml",
                "sources = ['start']
protect_time = 2.0",
            ),
            ("profile/rules/exit.luau", rules),
            ("tables/npc_templates.toml", templates),
            ("tables/npc_combat.toml", combat),
            ("zones/synthetic.cszsrv", zone),
        ]),
        ..Default::default()
    })
}

#[derive(Clone, Copy)]
struct Scenario {
    zone: ZoneId,
    monster: u32,
    strong: u32,
}

type Stream = Vec<(u16, Vec<u8>)>;

struct Peer {
    bot: Bot,
    stream: Stream,
}

impl Peer {
    async fn receive(&mut self) -> ServerMessage {
        let message = timeout(WAIT, recv_without_server_clock(&mut self.bot))
            .await
            .unwrap()
            .unwrap();
        self.stream
            .push((message.id(), message.encode(PROTOCOL_VERSION.minor).unwrap()));
        message
    }

    async fn through<T>(&mut self, mut accept: impl FnMut(ServerMessage) -> Option<T>) -> T {
        timeout(WAIT, async {
            loop {
                let message = self.receive().await;
                if let Some(value) = accept(message) {
                    return value;
                }
            }
        })
        .await
        .unwrap()
    }

    async fn gm(&mut self, line: &str) -> GmResult {
        self.bot.gm_command(line).unwrap();
        self.through(|message| match message {
            ServerMessage::GmResult(result) => Some(result),
            _ => None,
        })
        .await
    }

    // A normal command provides a FIFO marker even for a dead player. Keep the
    // marker and every message before it in the byte comparison.
    async fn drain(&mut self) -> Vec<ServerMessage> {
        self.bot.gm_command("help").unwrap();
        let mut batch = Vec::new();
        self.through(|message| {
            if matches!(message, ServerMessage::GmResult(_)) {
                return Some(());
            }
            batch.push(message);
            None
        })
        .await;
        batch
    }

    async fn ready_again(&mut self, zone: ZoneId) {
        self.bot
            .send(ClientMessage::ZoneReady(ZoneReady { zone }))
            .unwrap();
        self.through(|message| match message {
            ServerMessage::ZoneEntered(entered) => {
                assert_eq!(entered.zone, zone);
                Some(())
            }
            _ => None,
        })
        .await;
    }
}

async fn admit(
    server: &Server,
    tls: &BotTls,
    name: &str,
    gm: GmLevel,
    nation: u8,
    zone: ZoneId,
    position: [f32; 3],
) -> (Peer, EnterWorld) {
    let (bot, entered, _) = join(server, tls, name, gm, nation, zone, position).await;
    (
        Peer {
            bot,
            stream: Vec::new(),
        },
        entered,
    )
}

pub(super) struct JoinCharacter<'a> {
    pub name: &'a str,
    pub gm: GmLevel,
    pub nation: u8,
    pub zone: ZoneId,
    pub position: [f32; 3],
    pub race: u16,
    pub class: u16,
    pub stats: Vec<cs_storage::StatValue>,
    /// Stored national standing at creation (WAR-130).
    pub standing: cs_storage::WarStanding,
}

pub(super) async fn join(
    server: &Server,
    tls: &BotTls,
    name: &str,
    gm: GmLevel,
    nation: u8,
    zone: ZoneId,
    position: [f32; 3],
) -> (Bot, EnterWorld, cs_bot::ZoneEntry) {
    join_as(
        server,
        tls,
        JoinCharacter {
            name,
            gm,
            nation,
            zone,
            position,
            race: 1,
            class: 1,
            stats: Vec::new(),
            standing: Default::default(),
        },
    )
    .await
}

pub(super) async fn join_as(
    server: &Server,
    tls: &BotTls,
    setup: JoinCharacter<'_>,
) -> (Bot, EnterWorld, cs_bot::ZoneEntry) {
    let JoinCharacter {
        name,
        gm,
        nation,
        zone,
        position,
        race,
        class,
        stats,
        standing,
    } = setup;
    let store = server.storage();
    let hash = cs_storage::password::hash(PASSWORD, &server.config().login.password_hash).unwrap();
    let account = store.create_account(name, hash).unwrap().await.unwrap();
    store.set_gm_level(account.id, gm).unwrap().await.unwrap();
    let character = store
        .create_character(NewCharacter {
            account_id: account.id,
            world: WORLD,
            slot: 0,
            name: name.into(),
            nation,
            race,
            class,
            appearance: vec![],
            state: CharacterState {
                zone,
                position,
                hp: u32::MAX,
                mp: u32::MAX,
                stats,
                ..CharacterState::default()
            },
        })
        .unwrap()
        .await
        .unwrap();
    if standing != cs_storage::WarStanding::default() {
        // Creation starts every character at zero standing; seed it through the normal save path.
        let mut state = character.state.clone();
        state.standing = standing;
        store
            .save_character_state(character.id, state)
            .unwrap()
            .await
            .unwrap();
    }
    let mut bot = profile_world(server, tls, name).await;
    let entered = bot.select_character(character.id.0).await.unwrap();
    assert_eq!(entered.zone, zone);
    let entry = bot.zone_ready(zone).await.unwrap();
    assert_eq!(entry.entered.zone, zone);
    (bot, entered, entry)
}

pub(super) async fn profile_world(server: &Server, tls: &BotTls, name: &str) -> Bot {
    let realm = server.content().release_identity().realm.to_string();
    let build = server.content().release.client().recommended.to_string();
    let mut login = connect(server.login_addr().unwrap(), tls.clone()).await;
    login
        .hello(Bot::hello_request(&build, Platform::Linux, &realm, Role::Login))
        .await
        .unwrap()
        .unwrap();
    login.login(name, PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(WORLD).await.unwrap();
    let mut bot = connect(server.world_addr(WORLD).unwrap(), tls.clone()).await;
    bot.hello(Bot::hello_request(build, Platform::Linux, realm, Role::World))
        .await
        .unwrap()
        .unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    bot
}

async fn advance(server: &Server, zone: ZoneId, ticks: u64) {
    if ticks != 0 {
        assert!(matches!(
            server
                .test_combat(WORLD, zone, Command::AdvanceTicks(ticks))
                .await,
            Some(Reply::TickTimes { .. })
        ));
    }
}

async fn ground(server: &Server, zone: ZoneId, at: [f32; 3]) -> Option<[f32; 3]> {
    match server.test_combat(WORLD, zone, Command::GroundPoint(at)).await {
        Some(Reply::GroundPoint(point)) => Some(point),
        _ => None,
    }
}

pub(super) fn profile_release(config: &mut cs_server::config::ContentConfig, root: &Path) {
    assert!(
        root.is_dir(),
        "expected a packaged release directory: {}",
        root.display()
    );
    let live = root.join("channels/live.release");
    let manifest = if live.is_file() {
        live
    } else if let Ok(marker) = std::fs::read_to_string(root.join("current")) {
        root.join(marker.trim())
    } else {
        let mut files = std::fs::read_dir(root.join("channels"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "release"));
        let manifest = files.next().expect("expected a .release file");
        assert!(files.next().is_none(), "select a release with a current marker");
        manifest
    };
    let identity =
        cs_pack_core::ReleaseManifest::decode_zstd(&std::fs::read(&manifest).unwrap(), &config.limits)
            .unwrap()
            .identity();
    config.path = root.to_owned();
    config.realm = identity.realm;
    config.channel = identity.channel;
    let realm = root.join("realm.toml");
    config.realm_file = realm.is_file().then_some(realm);
}

fn death(batch: &[ServerMessage], victim: EntityId) -> Option<Death> {
    batch.iter().find_map(|message| match message {
        ServerMessage::Death(death) if death.id == victim => Some(death.clone()),
        _ => None,
    })
}

fn assert_protected(batch: &[ServerMessage], id: EntityId, expected: bool) {
    let state = batch
        .iter()
        .rev()
        .find_map(|message| match message {
            ServerMessage::EntityState(state) if state.id == id => Some(state.state),
            _ => None,
        })
        .expect("expected the bot's EntityState");
    assert_eq!(state & DEAD, 0);
    assert_eq!(state & PROTECTED != 0, expected);
}

async fn assert_respawn(
    server: &Server,
    original_zone: ZoneId,
    nation: u8,
    at_death: [f32; 3],
    respawn: &Respawn,
) {
    let content = server.content();
    let destination = &content.hosted_zones[&respawn.zone].data;
    let near = |a: f32, b: f32| (a - b).abs() < 0.01;
    let within_start = || {
        let [x, _, z] = destination.start.position;
        near(respawn.position[0], x)
            && near(respawn.position[2], z)
            && near(respawn.heading, destination.start.heading)
    };
    let within_table = |zone| {
        content.server_data.respawn_point(zone, nation).and_then(|row| {
            if row.to_zone.unwrap_or(u32::from(zone)) != u32::from(respawn.zone) {
                return None;
            }
            let bounds: Vec<_> = row.area.iter().collect();
            let [a, b, c, d]: [f32; 4] = bounds.try_into().unwrap();
            let [x, _, z] = respawn.position;
            Some(
                (a.min(c)..=a.max(c)).contains(&x)
                    && (b.min(d)..=b.max(d)).contains(&z)
                    && near(respawn.heading, row.heading.unwrap_or(0.0)),
            )
        })
    };
    let nearest_bind = || {
        let distance = |[x, _, z]: [f32; 3], [a, _, b]: [f32; 3]| (x - a).hypot(z - b);
        destination
            .binds
            .iter()
            .filter(|bind| bind.nation == nation)
            .min_by(|a, b| distance(a.position, at_death).total_cmp(&distance(b.position, at_death)))
            .map(|bind| {
                distance(bind.position, respawn.position) <= bind.radius + 0.01
                    && near(respawn.heading, bind.heading)
            })
    };
    let matches = if respawn.zone != original_zone {
        // A source table can send the player across zones. Otherwise WLD-097
        // uses the redirected zone's table or its start.
        within_table(original_zone) == Some(true) || within_table(respawn.zone).unwrap_or_else(within_start)
    } else {
        let sources = content.profile.list("respawn.sources").map_or_else(
            || vec!["bind", "start"],
            |sources| {
                sources
                    .iter()
                    .filter_map(|source| match source {
                        ProfileValue::Str(source) => Some(source.as_str()),
                        _ => None,
                    })
                    .collect()
            },
        );
        sources
            .into_iter()
            .find_map(|source| match source {
                "table" => within_table(original_zone),
                "bind" => nearest_bind(),
                "start" => Some(within_start()),
                _ => None,
            })
            .unwrap_or(false)
    };
    assert!(matches, "unexpected respawn source or position: {respawn:?}");
    assert_eq!(
        ground(server, respawn.zone, respawn.position).await,
        Some(respawn.position)
    );
    assert!(respawn.hp > 0);
}

async fn session(release: &BuiltRelease, external: Option<&Path>, scenario: Scenario) -> [Stream; 2] {
    let Scenario {
        zone,
        monster,
        strong,
    } = scenario;
    let (_work, _, mut config, tls) = fixture(release);
    if let Some(root) = external {
        profile_release(&mut config.content, root);
    }
    config.manual_zone_ticks_for_test = true;
    config.worlds[0].simulation_seed = Some(SEED);
    config.limits.rate_gm_burst = 4096;
    let server = Server::start(config).await.unwrap();
    let hz = u64::from(server.config().worlds[0].tick_rate_hz);
    let Some(Reply::NpcSpawn {
        id: enemy,
        kind,
        nation: enemy_nation,
        position: [x, y, z],
    }) = server
        .test_combat(WORLD, zone, Command::SpawnedNpc(monster))
        .await
    else {
        panic!("zone {zone} does not have a regular spawn of template {monster}");
    };
    let boss = server.content().server_data.npc(strong).unwrap();
    assert_eq!(kind, NpcKind::Monster);
    assert_eq!(boss.template.kind, NpcKind::Monster);
    assert!(
        boss.template.level >= 10,
        "the spawned monster must be far above level 1"
    );
    let nation = (1..=3)
        .find(|nation| *nation != enemy_nation && *nation != boss.template.nation)
        .unwrap();

    let mut approach = None;
    for (dx, dz) in [(3.0, 0.0), (-3.0, 0.0), (0.0, 3.0), (0.0, -3.0)] {
        if let Some(point) = ground(&server, zone, [x + dx, y, z + dz]).await {
            approach = Some((point, dx, dz));
            break;
        }
    }
    let (start, dx, dz) = approach.expect("need ground beside the monster");
    let (mut walker, entered) = admit(&server, &tls, BOT, GmLevel::Player, nation, zone, start).await;
    assert_eq!(entered.self_state.level, 1);
    let victim = entered.entity;
    let (mut helper, guide) = admit(&server, &tls, HELPER, GmLevel::GameMaster, nation, zone, start).await;
    let mut position = entered.position;
    advance(&server, zone, hz).await;
    for step in 1..=4 {
        let scale = 1.0 - f32::from(step) * 0.2;
        position = ground(&server, zone, [x + dx * scale, position[1], z + dz * scale])
            .await
            .unwrap();
        walker
            .bot
            .move_input(MoveInput {
                seq: step,
                tick: u32::MAX,
                position,
                heading: 0.0,
                mode: MoveMode::Walk,
                speed: None,
            })
            .unwrap();
        walker.drain().await;
        advance(&server, zone, hz).await;
        let observed = helper.drain().await;
        let received = walker.drain().await;
        assert!(
            observed.iter().any(|message| {
                matches!(message, ServerMessage::EntityMove(movement) if movement.id == victim
                && movement.position == position && movement.mode == MoveMode::Walk)
            }),
            "the helper did not observe walk step {step} to {position:?}: {observed:?}; walker: {received:?}"
        );
        assert!(
            received
                .iter()
                .all(|m| !matches!(m, ServerMessage::MoveCorrection(_))),
            "{received:?}"
        );
    }
    walker.bot.target(Some(enemy)).unwrap();
    walker.bot.target_hp(enemy).unwrap();
    let health = walker
        .through(|message| match message {
            ServerMessage::TargetHp(hp) if hp.id == enemy => Some(hp),
            _ => None,
        })
        .await;
    assert!(health.hp > 0 && health.hp <= health.hp_max);
    walker.bot.attack_start(enemy).unwrap();
    walker.drain().await;

    let (mut outgoing, mut incoming) = (false, false);
    for _ in 0..240 {
        advance(&server, zone, hz.div_ceil(2)).await;
        for message in walker.drain().await {
            match message {
                ServerMessage::AttackResult(hit) => {
                    outgoing |= hit.attacker == victim && hit.target == enemy;
                    incoming |= hit.attacker == enemy && hit.target == victim;
                }
                ServerMessage::Death(dead) => assert_ne!(dead.id, victim, "bot died before the GM spawn"),
                _ => {}
            }
        }
        helper.drain().await;
        if outgoing && incoming {
            break;
        }
    }
    assert!(outgoing && incoming, "expected attacks in both directions");
    walker.bot.attack_stop().unwrap();
    walker.drain().await;

    let result = helper.gm(&format!("goto {BOT}")).await;
    assert!(result.ok, "{result:?}");
    let result = helper.gm(&format!("spawn {strong}")).await;
    assert!(result.ok, "{result:?}");
    let spawned = walker
        .through(|message| match message {
            ServerMessage::EntitySpawn(npc) if npc.template == strong && npc.kind == EntityKind::Monster => {
                Some(npc)
            }
            _ => None,
        })
        .await;
    assert_eq!(spawned.position, position);
    let mut killed = None;
    for _ in 0..120 {
        advance(&server, zone, hz).await;
        killed = death(&walker.drain().await, victim);
        helper.drain().await;
        if killed.is_some() {
            break;
        }
    }
    if let Some(death) = killed {
        assert_eq!(
            death.killer,
            Some(spawned.id),
            "expected death by the spawned monster"
        );
    } else {
        let result = helper.gm(&format!("kill {BOT}")).await;
        assert!(result.ok, "{result:?}");
        assert_eq!(
            death(&walker.drain().await, victim).unwrap().killer,
            Some(guide.entity)
        );
        assert!(external.is_some(), "the synthetic monster must kill the bot");
    }

    walker.bot.respawn_request().unwrap();
    let respawn = loop {
        match walker.receive().await {
            ServerMessage::ZoneChange(change) => walker.ready_again(change.zone).await,
            ServerMessage::Respawn(respawn) => break respawn,
            _ => {}
        }
    };
    if external.is_none() {
        assert_eq!(respawn.position, START);
    }
    assert_respawn(&server, zone, nation, position, &respawn).await;
    let profile = &server.content().profile;
    let protect_time = Duration::from_secs_f64(profile.float("respawn.protect_time").unwrap_or(0.0));
    assert_protected(&walker.drain().await, victim, !protect_time.is_zero());

    let result = helper.gm(&format!("goto {BOT}")).await;
    assert!(result.ok, "{result:?}");
    if respawn.zone != zone {
        let destination = helper
            .through(|message| match message {
                ServerMessage::ZoneChange(change) => Some(change.zone),
                _ => None,
            })
            .await;
        assert_eq!(destination, respawn.zone);
        helper.ready_again(destination).await;
    }
    walker
        .bot
        .send_chat(ChatSend {
            channel: ChatChannel::Say,
            to: None,
            text: SAY.into(),
        })
        .unwrap();
    let heard = helper
        .through(|message| match message {
            ServerMessage::ChatReceive(chat) => Some(chat),
            _ => None,
        })
        .await;
    assert_eq!(
        (heard.channel, heard.from_id, heard.text.as_str()),
        (ChatChannel::Say, Some(victim), SAY)
    );

    if !protect_time.is_zero() {
        let tick = Duration::from_secs_f64(1.0 / hz as f64);
        let expires = u64::try_from(protect_time.as_nanos().div_ceil(tick.as_nanos())).unwrap();
        advance(&server, respawn.zone, expires - 1).await;
        assert!(walker.drain().await.iter().all(|message| {
            !matches!(message, ServerMessage::EntityState(state)
                if state.id == victim && state.state & PROTECTED == 0)
        }));
        advance(&server, respawn.zone, 1).await;
        assert!(walker.drain().await.iter().any(|message| {
            matches!(message, ServerMessage::EntityState(state)
                if state.id == victim && state.state & (DEAD | PROTECTED) == 0)
        }));
    }
    walker.drain().await;
    helper.drain().await;
    drop(walker.bot);
    drop(helper.bot);
    server.shutdown().await.unwrap();
    [walker.stream, helper.stream]
}

async fn replay(release: &BuiltRelease, external: Option<&Path>, scenario: Scenario) {
    let first = session(release, external, scenario).await;
    let second = session(release, external, scenario).await;
    for (name, (first, second)) in [BOT, HELPER].into_iter().zip(first.iter().zip(&second)) {
        for (index, (a, b)) in first.iter().zip(second).enumerate() {
            assert_eq!(a, b, "{name}'s message {index} differs between seeded runs");
        }
        assert_eq!(first.len(), second.len(), "{name}'s stream length differs");
    }
}

fn input<T: std::str::FromStr>(name: &str) -> T {
    env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| panic!("{name} must be set to a numeric ID"))
}

/// T-WLD-19 and the replay half of T-WLD-18, over the real login and world sockets.
/// The default scenario uses a synthetic release. Set `CS_M6_EXIT_RELEASE` to a server release directory,
/// `CS_M6_EXIT_ZONE` to a hosted zone ID, `CS_M6_EXIT_MONSTER` to a template ID present in
/// that zone's permanent spawns, and `CS_M6_EXIT_STRONG_MONSTER` to a high-level monster
/// template ID. With no release directory the external variant is skipped.
#[tokio::test]
async fn t_wld_19_m6_exit_bot_session() {
    let release = synthetic_release();
    if let Some(root) = env::var_os("CS_M6_EXIT_RELEASE") {
        let scenario = Scenario {
            zone: input("CS_M6_EXIT_ZONE"),
            monster: input("CS_M6_EXIT_MONSTER"),
            strong: input("CS_M6_EXIT_STRONG_MONSTER"),
        };
        replay(&release, Some(&PathBuf::from(root)), scenario).await;
    } else {
        eprintln!("T-WLD-19 external release skipped (CS_M6_EXIT_RELEASE is unset)");
        replay(
            &release,
            None,
            Scenario {
                zone: 1,
                monster: 1,
                strong: 2,
            },
        )
        .await;
    }
}
