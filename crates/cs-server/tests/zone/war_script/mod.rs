#![allow(
    clippy::panic,
    reason = "acceptance failures identify the bot and scripted step"
)]

use cs_server::clans::api::RankingSubject;
use cs_storage::ManualClock;

use super::*;

mod expected;
pub(crate) mod fixture;

const WAR: u16 = 7;
const ARENA: ZoneId = 2;
const TEAM_SIZE: usize = 24;
const CAP: usize = 12;
const SEED: u64 = 0x14_2026;
const START: i64 = 1_780_000_000;
const WAR_NAME: &str = "war14.name";
const HOME: [f32; 3] = [20.0, 0.0, 4.0];
const NATIONS: [&str; 2] = ["war14.amber", "war14.birch"];
const CLANS: [&str; 2] = ["Amber", "Birch"];

fn home(nation: u8) -> ZoneId {
    if nation == 1 { 1 } else { 3 }
}

pub(crate) struct Player {
    pub(crate) name: String,
    pub(crate) id: CharId,
    pub(crate) nation: u8,
    pub(crate) enters_war: bool,
}

pub(crate) struct Peer {
    pub(crate) player: Player,
    pub(crate) bot: Bot,
    players: BTreeMap<String, p::EntityId>,
    npcs: BTreeMap<u32, p::EntitySpawn>,
    pub(crate) trace: Vec<S>,
    record: fn(&S) -> bool,
}

impl Peer {
    async fn join(server: &Server, tls: BotTls, player: Player) -> Self {
        let mut bot = world(server, tls, &player.name).await;
        let entry = timeout(WAIT, bot.select_character(player.id.0))
            .await
            .unwrap()
            .unwrap();
        assert_eq!((entry.zone, entry.position), (home(player.nation), HOME));
        assert_eq!(entry.self_state.nation, player.nation);
        let mut peer = Self::new(bot, player, |msg| {
            matches!(
                msg,
                S::WarState(_)
                    | S::WarObjectives(_)
                    | S::WarObjectiveChange(_)
                    | S::WarScore(_)
                    | S::Notice(_)
                    | S::Timer(_)
            )
        });
        peer.ready(entry.zone).await;
        peer
    }

    pub(crate) fn new(bot: Bot, player: Player, record: fn(&S) -> bool) -> Self {
        Self {
            player,
            bot,
            players: BTreeMap::new(),
            npcs: BTreeMap::new(),
            trace: Vec::new(),
            record,
        }
    }

    pub(crate) async fn until(&mut self, step: &str, end: impl Fn(&S) -> bool) -> S {
        let mut last = None;
        timeout(WAIT, async {
            loop {
                let message = self.bot.recv().await.unwrap_or_else(|error| {
                    panic!("{} disconnected during {step}: {error}", self.player.name)
                });
                if (self.record)(&message) {
                    self.trace.push(message.clone());
                }
                match &message {
                    S::EntitySpawn(spawn) if spawn.kind == p::EntityKind::Player => {
                        self.players.insert(spawn.name.clone(), spawn.id);
                    }
                    S::EntitySpawn(spawn) => {
                        self.npcs.insert(spawn.template, spawn.clone());
                    }
                    S::EntityState(state) => {
                        if let Some(spawn) = self.npcs.values_mut().find(|spawn| spawn.id == state.id) {
                            spawn.state = state.state;
                        }
                    }
                    _ => {}
                }
                if end(&message) {
                    return message;
                }
                last = Some(message.id());
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{} waiting for {step}, last packet {last:?}", self.player.name))
    }

    pub(crate) async fn ready(&mut self, zone: ZoneId) {
        self.players.clear();
        self.npcs.clear();
        self.bot.send(C::ZoneReady(p::ZoneReady { zone })).unwrap();
        self.until(
            "ZoneEntered",
            |msg| matches!(msg, S::ZoneEntered(entry) if entry.zone == zone),
        )
        .await;
    }

    pub(crate) async fn gm(&mut self, line: &str) {
        self.bot.gm_command(line).unwrap();
        let S::GmResult(result) = self.until(line, |msg| matches!(msg, S::GmResult(_))).await else {
            unreachable!()
        };
        assert!(
            result.ok,
            "{}: GM command refused ({})",
            line.split_whitespace().next().unwrap_or_default(),
            result.text.strip_prefix("clan service refused: ").unwrap_or(
                if result
                    .text
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
                {
                    &result.text
                } else {
                    "command error"
                }
            )
        );
    }

    async fn notice(&mut self, key: &str) {
        self.until(
            key,
            |msg| matches!(msg, S::Notice(notice) if notice.text.as_deref() == Some(key)),
        )
        .await;
    }

    async fn enter_arena(&mut self) {
        let trace_start = self.trace.len();
        self.bot.object_use(p::ObjectUse { event_id: 1 }).unwrap();
        if self.player.enters_war {
            self.until(
                "warp into war",
                |msg| matches!(msg, S::ZoneChange(change) if change.zone == ARENA),
            )
            .await;
            self.ready(ARENA).await;
            assert!(
                !self.trace[trace_start..]
                    .iter()
                    .any(|msg| matches!(msg, S::Timer(_))),
                "{} received the timer before ZoneEntered",
                self.player.name
            );
            self.until("arrival timer", |msg| matches!(msg, S::Timer(_)))
                .await;
        } else {
            let S::WarpResult(result) = self
                .until("war cap refusal", |msg| {
                    matches!(msg, S::WarpResult(_) | S::ZoneChange(_))
                })
                .await
            else {
                panic!("{} entered an already full war", self.player.name)
            };
            assert_eq!(
                (result.id, result.code, result.args),
                (1, p::WarpCode::War, vec!["full".into()])
            );
        }
    }

    async fn kill(&mut self, target: p::EntityId) {
        self.bot.attack_start(target).unwrap();
        self.until(
            "scripted death",
            |msg| matches!(msg, S::Death(dead) if dead.id == target),
        )
        .await;
        self.bot.attack_stop().unwrap();
    }

    pub(crate) async fn finish_stream(&mut self) {
        self.bot
            .gm_command(crate::network_support::BARRIER_COMMAND)
            .unwrap();
        let reply = self
            .until("stream barrier", |msg| matches!(msg, S::GmResult(_)))
            .await;
        assert!(matches!(reply, S::GmResult(result) if !result.ok));
    }
}

fn configure(config: &mut ServerConfig) -> Arc<ManualClock> {
    config.login.password_hash.memory_kib = 1024;
    config.worlds[0].simulation_seed = Some(SEED);
    config.worlds[0].outbound_capacity = 4096;
    // All 49 local peers authenticate and the GM issues several consecutive commands.
    config.limits.rate_gm_burst = 32;
    config.war.set_clock_for_test(START)
}

fn roster(config: &ServerConfig) -> (Player, Vec<Player>) {
    let mut names = vec![("Admin".to_owned(), 1, false)];
    for (nation, prefix) in [(1, "Amber"), (2, "Birch")] {
        names.extend((0..TEAM_SIZE).map(|index| (format!("{prefix}{index:02}"), nation, index < CAP)));
    }
    seed(
        config,
        &names.iter().map(|(name, _, _)| name.as_str()).collect::<Vec<_>>(),
    );
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let mut players = names
        .into_iter()
        .map(|(name, nation, enters_war)| {
            let id = prepare_fighter(&db, &name, nation, home(nation), 0);
            let mut saved = db.load_character(id).unwrap().unwrap();
            saved.state.position = HOME;
            saved.state.standing.points = 20;
            saved.state.standing.points_month = 20;
            db.save_character_state(id, &saved.state).unwrap();
            Player {
                name,
                id,
                nation,
                enters_war,
            }
        })
        .collect::<Vec<_>>();
    let admin = db.get_account_by_name("Admin").unwrap().unwrap();
    db.set_gm_level(admin.id, GmLevel::Administrator).unwrap();
    (players.remove(0), players)
}

async fn appoint_setup(server: &Server, gm: &mut Peer, bots: &mut [Peer]) {
    for (nation, clan, chief, founding_member) in
        [(1, CLANS[0], 0, 1), (2, CLANS[1], TEAM_SIZE, TEAM_SIZE + 1)]
    {
        let founder = &mut bots[founding_member];
        founder.bot.confirm_social_clan_create(clan.into()).unwrap();
        let result = founder
            .until("clan creation", |msg| {
                matches!(msg, S::SocialResult(result)
            if result.action == p::SocialAction::ClanCreate)
            })
            .await;
        assert!(matches!(result, S::SocialResult(result) if result.code == p::SocialCode::Ok));
        let chief = &bots[chief].player;
        gm.gm(&format!("clan add {clan} {} 2", chief.name)).await;
        gm.gm(&format!("clan chief {clan} {}", chief.name)).await;
        let clans = server.clans(WORLD).unwrap();
        let member = clans.membership(chief.id).unwrap();
        assert_eq!(member.duty, 1);
        assert_eq!(chief.nation, nation);
    }
    gm.gm("ranking compute 1").await;
    for chief in [&bots[0], &bots[TEAM_SIZE]] {
        let clans = server.clans(WORLD).unwrap();
        let membership = clans.membership(chief.player.id).unwrap();
        let place = clans
            .ranking_place(1, RankingSubject::Clan(membership.clan))
            .unwrap();
        assert_eq!(
            (place.nation, place.place, place.score),
            (chief.player.nation, 1, 2)
        );
    }
}

#[derive(Clone, Copy)]
struct Destruction {
    attacker: usize,
    index: u8,
    owner: u8,
    name: &'static str,
    score: Option<[i32; 2]>,
}

const DESTRUCTIONS: [Destruction; 7] = [
    Destruction {
        attacker: 0,
        index: 5,
        owner: 1,
        name: "war14.monument_one",
        score: Some([12, 5]),
    },
    Destruction {
        attacker: TEAM_SIZE + 1,
        index: 6,
        owner: 2,
        name: "war14.monument_two",
        score: Some([9, 8]),
    },
    Destruction {
        attacker: 0,
        index: 7,
        owner: 1,
        name: "war14.monument_three",
        score: Some([14, 3]),
    },
    Destruction {
        attacker: TEAM_SIZE + 1,
        index: 8,
        owner: 2,
        name: "war14.monument_four",
        score: Some([7, 10]),
    },
    Destruction {
        attacker: TEAM_SIZE + 1,
        index: 1,
        owner: 0,
        name: "war14.keeper_one",
        score: None,
    },
    Destruction {
        attacker: 0,
        index: 3,
        owner: 0,
        name: "war14.keeper_three",
        score: None,
    },
    Destruction {
        attacker: 0,
        index: 4,
        owner: 0,
        name: "war14.keeper_four",
        score: None,
    },
];
const KILLS: [(usize, usize); 3] = [(0, TEAM_SIZE), (TEAM_SIZE + 1, 2), (0, TEAM_SIZE + 2)];

async fn destroy(gm: &mut Peer, bots: &mut [Peer], step: Destruction) {
    let bot = &mut bots[step.attacker];
    let template = u32::from(step.index);
    let target = bot.npcs[&template].id;
    bot.kill(target).await;
    gm.notice(if step.score.is_some() {
        "war14.monument"
    } else {
        "war14.keeper"
    })
    .await;
    if step.score.is_some() && bot.npcs[&template].nation != step.owner {
        bot.until("monument respawn with captured owner", |msg|
            matches!(msg, S::EntitySpawn(spawn) if spawn.template == template && spawn.nation == step.owner)).await;
    }
}

async fn capture_flag(gm: &mut Peer, bot: &mut Peer) {
    let flag = bot.npcs[&9].id;
    let gate = bot.npcs[&10].id;
    for template in [9, 10] {
        assert_ne!(bot.npcs[&template].state & p::entity_state_bits::OPEN, 0);
    }
    bot.bot.interact(flag).unwrap();
    bot.until("flag capture closes the gate", |msg| {
        matches!(msg, S::EntityState(state)
        if state.id == gate && state.state & p::entity_state_bits::OPEN == 0)
    })
    .await;
    gm.notice("war14.capture").await;
    assert_eq!(bot.npcs[&9].state & p::entity_state_bits::OPEN, 0);
    bot.bot.interact(flag).unwrap();
    bot.until("flag cannot be captured twice", |msg| {
        matches!(msg, S::ObjectResult(row) if row.event_id == 109
            && row.service == p::ObjectService::Switch && row.code == p::ObjectCode::NotAllowed)
    })
    .await;
    bot.bot
        .move_input(input([4.5, 0.0, 4.0], 1, MoveMode::Walk, None))
        .unwrap();
    bot.until(
        "closed gate blocks movement",
        |msg| matches!(msg, S::MoveCorrection(msg) if msg.seq == 1),
    )
    .await;
}

async fn run(mut config: ServerConfig, tls: BotTls) -> Vec<Vec<S>> {
    let clock = configure(&mut config);
    let db_path = config.storage.path.clone();
    let budget = Duration::from_secs(1) / u32::from(config.worlds[0].tick_rate_hz);
    let (admin, players) = roster(&config);
    let server = Server::start(config).await.unwrap();
    let mut gm = Peer::join(&server, tls.clone(), admin).await;
    let mut bots = Vec::new();
    for player in players {
        bots.push(Peer::join(&server, tls.clone(), player).await);
    }
    appoint_setup(&server, &mut gm, &mut bots).await;

    gm.gm("war open 7 10").await;
    clock.set(START + 1);
    for bot in &mut bots {
        bot.enter_arena().await;
    }
    gm.gm("war commanders 7").await;
    let clans = server.clans(WORLD).unwrap();
    for index in [0, TEAM_SIZE] {
        assert_eq!(clans.membership(bots[index].player.id).unwrap().duty, 3);
    }

    clock.set(START + 2);
    for (killer, victim) in KILLS {
        let target_name = bots[victim].player.name.clone();
        let bot = &mut bots[killer];
        if !bot.players.contains_key(&target_name) {
            bot.until(
                "opponent in view",
                |msg| matches!(msg, S::EntitySpawn(spawn) if spawn.name == target_name),
            )
            .await;
        }
        bot.kill(bot.players[&target_name]).await;
    }
    bots[TEAM_SIZE].notice("war14.commander_killed").await;
    assert_eq!(clans.membership(bots[TEAM_SIZE].player.id).unwrap().duty, 1);
    for step in &DESTRUCTIONS[..4] {
        destroy(&mut gm, &mut bots, *step).await;
    }
    capture_flag(&mut gm, &mut bots[0]).await;
    for step in &DESTRUCTIONS[4..] {
        destroy(&mut gm, &mut bots, *step).await;
    }
    gm.notice("war14.closing").await;
    clock.set(START + 20);
    gm.notice("war14.won").await;
    clock.set(START + 50);
    gm.notice("war14.banish").await;
    assert_eq!(clans.membership(bots[0].player.id).unwrap().duty, 3);
    clock.set(START + 62);
    for bot in bots.iter_mut().filter(|bot| bot.player.enters_war) {
        let zone = home(bot.player.nation);
        let change = bot
            .until("banishment", |msg| matches!(msg, S::ZoneChange(_)))
            .await;
        assert!(matches!(change, S::ZoneChange(msg) if (msg.zone, msg.position) == (zone, HOME)));
        bot.ready(zone).await;
    }
    assert_eq!(clans.membership(bots[0].player.id).unwrap().duty, 1);
    clock.set(START + 122);
    gm.until(
        "war ended",
        |msg| matches!(msg, S::WarState(state) if state.state == p::WarPhase::Closed),
    )
    .await;
    expected::outcomes(&server, &db_path, &bots).await;
    let stats = server.zone_tick_stats();
    for zone in [1, ARENA, 3] {
        let stats = stats
            .iter()
            .find(|stats| stats.world == WORLD && stats.zone == zone)
            .unwrap();
        // SRV-030's budget holds for the mean everywhere. On a loaded shared machine a single tick can be
        // descheduled for hundreds of milliseconds, so the worst tick is asserted only on reference hardware
        // (CS_TICK_BUDGET_STRICT=1, as for T-WLD-18) and printed otherwise.
        let strict = std::env::var_os("CS_TICK_BUDGET_STRICT").is_some_and(|value| value == "1");
        assert!(
            stats.ticks > 0 && stats.mean <= budget && (!strict || stats.worst <= budget),
            "tick budget {budget:?} (strict worst: {strict}): {stats:?}"
        );
        if stats.worst > budget {
            println!(
                "T-WAR-14 zone {zone}: worst tick {:?} over the {budget:?} budget (not strict)",
                stats.worst
            );
        }
        println!(
            "T-WAR-14 zone {zone}: {} ticks, mean {:?}, worst {:?}",
            stats.ticks, stats.mean, stats.worst
        );
    }
    let mut streams = Vec::new();
    for peer in std::iter::once(&mut gm).chain(&mut bots) {
        peer.finish_stream().await;
        let expected = expected::stream(&peer.player);
        for (index, (actual, expected)) in peer.trace.iter().zip(&expected).enumerate() {
            assert_eq!(actual, expected, "{} war message {index}", peer.player.name);
        }
        assert_eq!(peer.trace, expected, "{} complete war stream", peer.player.name);
        streams.push(std::mem::take(&mut peer.trace));
    }
    server.shutdown().await.unwrap();
    streams
}

#[tokio::test]
async fn t_war_14_scripted_war_replays_identically() {
    let release = fixture::synthetic();
    // The scenario accepts an already configured content release, like the packaged exit harness.
    let (_first, _, config, tls) = super::fixture(&release);
    let first = run(config, tls).await;
    let (_second, _, config, tls) = super::fixture(&release);
    let second = run(config, tls).await;
    assert_eq!(first, second, "same seed, per-client war message streams");
}
