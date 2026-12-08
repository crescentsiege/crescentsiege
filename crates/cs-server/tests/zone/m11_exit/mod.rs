//! Seeded loopback TLS exit session for T-CSS-20 (TST-004).

#![allow(clippy::panic, reason = "exit failures identify the step and affected peer")]

mod fixture;
mod rankings;
mod social;

use std::{path::Path, time::Duration};

use cs_bot::{Bot, proto::*};
use cs_formats::table::{KeyRef, Value as Cell};
use cs_script::Value;
use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply, Server};
use cs_storage::{CharId, GmLevel, SqliteStorage, Storage};
use tokio::time::{sleep, timeout};

use super::{
    BuiltRelease, WAIT, login_network,
    m6_exit::{join_as, profile_release},
    m8_exit::rules::Rules,
    m9_exit::starting_character,
    network_support::recv_without_server_clock,
};
use fixture::Scenario;

const WORLD: u16 = 1;
const A: &str = "ExitAlpha";
const B: &str = "ExitBeta";
const GM: &str = "ExitGuide";

#[derive(Clone, Copy)]
struct Zone<'a> {
    server: &'a Server,
    id: u16,
}

impl Zone<'_> {
    async fn command(self, command: Command) -> Reply {
        timeout(WAIT, self.server.test_combat(WORLD, self.id, command))
            .await
            .expect("M11 zone command timed out")
            .expect("M11 zone command refused")
    }

    async fn tick(self) {
        assert!(matches!(
            self.command(Command::AdvanceTicks(1)).await,
            Reply::TickTimes { .. }
        ));
    }

    async fn clock(self, elapsed: Duration, game: Duration) -> u64 {
        let Reply::ClockAdvanced(now) = self.command(Command::AdvanceClock { elapsed, game }).await else {
            panic!("expected the frozen world's test clock");
        };
        now.try_into().unwrap()
    }

    async fn view(self, who: &Peer) -> Value {
        let Reply::RuleEntity(view) = self.command(Command::RuleEntity(who.entity)).await else {
            panic!("missing live character {}", who.name);
        };
        view
    }
}

struct Peer {
    bot: Bot,
    name: &'static str,
    id: CharId,
    entity: EntityId,
    entry_stats: SelfStats,
    trace: Vec<ServerMessage>,
}

impl Peer {
    async fn receive<T>(
        &mut self,
        zone: Zone<'_>,
        step: &str,
        mut select: impl FnMut(&ServerMessage) -> Option<T>,
    ) -> T {
        timeout(WAIT, async {
            tokio::select! {
                result = async {
                    loop {
                        let message = recv_without_server_clock(&mut self.bot).await.unwrap();
                        let result = select(&message);
                        self.trace.push(message);
                        if let Some(value) = result {
                            break value;
                        }
                    }
                } => result,
                () = async {
                    loop {
                        zone.tick().await;
                        sleep(Duration::from_millis(2)).await;
                    }
                } => unreachable!(),
            }
        })
        .await
        .unwrap_or_else(|_| {
            let recent: Vec<_> = self.trace.iter().rev().take(8).collect();
            panic!("{} waiting for {step}, last packets {recent:?}", self.name)
        })
    }

    async fn sync(&mut self, zone: Zone<'_>) {
        let id = self.entity;
        self.bot.class_change_query(id).unwrap();
        self.receive(zone, "zone barrier", |msg| {
            matches!(msg, ServerMessage::ClassChangeOffer(offer) if offer.npc == id).then_some(())
        })
        .await;
        self.trace.pop();
    }

    async fn gm(&mut self, zone: Zone<'_>, command: &str) -> GmResult {
        self.bot.gm_command(command).unwrap();
        self.receive(zone, command, |msg| match msg {
            ServerMessage::GmResult(result) => Some(result.clone()),
            _ => None,
        })
        .await
    }

    async fn require_gm(&mut self, zone: Zone<'_>, command: &str) -> GmResult {
        let result = self.gm(zone, command).await;
        assert!(result.ok, "{command}: {result:?}");
        result
    }

    async fn result(&mut self, zone: Zone<'_>, action: SocialAction) -> SocialResult {
        let result = self
            .receive(zone, &format!("{action:?}"), |msg| match msg {
                ServerMessage::SocialResult(result) => Some(result.clone()),
                _ => None,
            })
            .await;
        assert_eq!(
            (result.action, result.code),
            (action, SocialCode::Ok),
            "{result:?}"
        );
        result
    }

    fn tag(&self, entity: EntityId) -> Option<&SocialTag> {
        self.trace.iter().rev().find_map(|msg| match msg {
            ServerMessage::EntitySocial(update) if update.id == entity => Some(&update.social),
            _ => None,
        })
    }
}

struct Session<'a> {
    zone: Zone<'a>,
    scenario: &'a Scenario,
    db: rusqlite::Connection,
    rules: Rules,
    a: Peer,
    b: Peer,
    gm: Peer,
    money: [u64; 2],
    stat: u16,
    monthly_stat: Option<u16>,
    initial_counter: u64,
    counter: u64,
    points: u64,
    clan: Option<ClanId>,
}

impl Session<'_> {
    fn content(&self) -> &cs_server::content::ContentBundle {
        self.zone.server.content()
    }

    fn number(&self, key: &str, default: u64) -> u64 {
        self.content()
            .profile
            .int(key)
            .map_or(default, |n| n.try_into().unwrap())
    }

    async fn check(&mut self, step: &str) {
        self.a.sync(self.zone).await;
        self.b.sync(self.zone).await;
        for (index, peer) in [&self.a, &self.b].into_iter().enumerate() {
            let live = self.zone.view(peer).await;
            assert_eq!(
                uint(&live, "money"),
                self.money[index],
                "{step}, {} live money",
                peer.name
            );
            if index == 1 {
                let state = self
                    .zone
                    .server
                    .storage()
                    .load_character(peer.id)
                    .unwrap()
                    .await
                    .unwrap()
                    .unwrap()
                    .state;
                // National points are stored as standing (WAR-130); stats only carry their display ids.
                let saved = state.standing.points;
                assert_eq!(
                    u64::try_from(saved).unwrap(),
                    self.counter,
                    "{step}, B saved counter"
                );
                let live = peer
                    .trace
                    .iter()
                    .rev()
                    .find_map(|message| match message {
                        ServerMessage::SelfStats(stats) => Some(stats),
                        _ => None,
                    })
                    .unwrap_or(&peer.entry_stats);
                let reported = |id| {
                    live.stats
                        .iter()
                        .find(|stat| stat.id == id)
                        .map_or(0, |stat| stat.value)
                };
                assert_eq!(
                    reported(self.stat) as u64,
                    self.counter,
                    "{step}, B reported counter"
                );
                if let Some(monthly) = self.monthly_stat {
                    assert_eq!(
                        reported(monthly) as u64,
                        self.initial_counter,
                        "{step}, B monthly stat"
                    );
                }
            }
        }
        let points = self.clan.map_or(0, |clan| {
            let bytes: [u8; 8] = self
                .db
                .query_row("SELECT points FROM clans WHERE id = ?", [clan], |row| row.get(0))
                .unwrap();
            u64::from_be_bytes(bytes)
        });
        assert_eq!(points, self.points, "{step}, saved clan points");
    }

    fn stat_id(&self, key: &str) -> Option<u16> {
        stat_id(self.content(), key)
    }
}

fn stat_id(content: &cs_server::content::ContentBundle, name: &str) -> Option<u16> {
    content.tables.get("stats")?.rows().find_map(|row| {
        let KeyRef::U32(id) = row.key() else { return None };
        (row.get("key") == Some(Cell::Str(name))).then(|| id.try_into().unwrap())
    })
}

fn uint(value: &Value, key: &str) -> u64 {
    value
        .field(key)
        .and_then(|value| value.as_int())
        .or_else(|| value.as_int())
        .and_then(|number| number.try_into().ok())
        .unwrap_or_else(|| panic!("missing nonnegative integer {key} in {value:?}"))
}

async fn run(
    release: &BuiltRelease,
    external: Option<&Path>,
    scenario: &Scenario,
) -> [Vec<ServerMessage>; 2] {
    let (_work, _, mut config, tls) = login_network::fixture(release);
    if let Some(root) = external {
        profile_release(&mut config.content, root);
        if config.content.realm_file.is_some() {
            config.content.release_dir = Some(root.to_owned());
        }
    }
    config.manual_zone_ticks_for_test = true;
    config.worlds[0].simulation_seed = Some(scenario.seed);
    config.worlds[0].outbound_capacity = 4096;
    config.worlds[0].save_interval = Duration::from_secs(1);
    config.limits.rate_gm_burst = 128;
    config.limits.rate_social_burst = 256;
    config.limits.rate_other_burst = 256;
    config.login.password_hash.memory_kib = 1024;
    let path = config.storage.path.clone();
    if scenario.synthetic {
        fixture::add_rival(&SqliteStorage::open_default(&path).unwrap());
    }
    let server = Server::start(config).await.unwrap();
    let zone = Zone {
        server: &server,
        id: scenario.zone,
    };
    let db = rusqlite::Connection::open(&path).unwrap();
    let mut ranks = rankings::Schedule::start(zone, &db).await;
    let content = server.content();
    let profile = &content.profile;
    let npc = if profile.bool("clans.create_npc").unwrap_or(false) {
        let template = scenario
            .npc
            .expect("CS_M11_EXIT_NPC is required for NPC creation");
        let Reply::NpcSpawn { id, position, .. } = zone.command(Command::SpawnedNpc(template)).await else {
            panic!("NPC template {template} is missing from zone {}", zone.id);
        };
        Some((id, position))
    } else {
        None
    };
    let [x, y, z] = scenario
        .position
        .or(npc.map(|(_, position)| position))
        .unwrap_or(content.hosted_zones[&zone.id].data.start.position);
    let counter = profile
        .str("clans.points_counter")
        .expect("T-CSS-20 needs clans.points_counter");
    let stat = stat_id(content, counter).expect("configured donation counter in stats");
    let monthly = stat_id(
        content,
        profile
            .str("points.month_stat")
            .unwrap_or("national_points_month"),
    );
    let min = profile.int("points.min").unwrap_or(0);
    let max = profile
        .int("points.max")
        .unwrap_or(i64::from(i32::MAX))
        .min(i64::from(i32::MAX));
    let donation = profile.int("clans.donate_min_counter").unwrap_or(0).max(1);
    let delta = scenario
        .points
        .unwrap_or_else(|| (donation + min.max(0) + 40).min(max).try_into().unwrap());
    assert!(i64::from(delta) >= donation && i64::from(delta) <= max && i64::from(delta) >= min);
    let level_min = profile.int("clans.create_level").unwrap_or(1).try_into().unwrap();
    let level = scenario.level.unwrap_or(level_min);
    assert!(
        level >= level_min,
        "CS_M11_EXIT_LEVEL is below clans.create_level"
    );

    let join = |name, gm, position, standing: cs_storage::WarStanding| {
        let mut setup = starting_character(content, zone.id, scenario.nation, name, gm, position);
        setup.standing = standing;
        let tls = &tls;
        let server = &server;
        async move {
            let Reply::GroundPoint(position) = zone.command(Command::GroundPoint(position)).await else {
                panic!("no walkable ground for {name}");
            };
            setup.position = position;
            let (bot, entered, entry) = timeout(WAIT, join_as(server, tls, setup)).await.unwrap();
            assert_eq!(entered.self_state.nation, scenario.nation);
            let account = server
                .storage()
                .get_account_by_name(name)
                .unwrap()
                .await
                .unwrap()
                .unwrap();
            assert_eq!(account.gm_level, gm);
            assert_eq!(entry.inventory.unwrap().money, 0);
            (
                Peer {
                    bot,
                    name,
                    id: CharId(entered.self_state.id),
                    entity: entered.entity,
                    entry_stats: entry.stats.unwrap(),
                    trace: Vec::new(),
                },
                entered.self_state.level,
            )
        }
    };
    let (mut gm, _) = join(
        GM,
        GmLevel::Administrator,
        [x - 1.5, y, z + 0.3],
        Default::default(),
    )
    .await;
    let help = gm.require_gm(zone, "help").await;
    let gm_points = help.text.split(", ").any(|name| name == "points");
    let grant = if gm_points {
        cs_storage::WarStanding::default()
    } else {
        eprintln!(
            "T-CSS-20 WAR-042: points GM command unavailable; seeding B's stored standing before entry"
        );
        // Entry normalises the monthly counter to the war clock's month (WAR-042), so seed that month.
        let offset = i64::from(server.config().war.utc_offset_minutes) * 60;
        let realm = time::OffsetDateTime::now_utc() + time::Duration::seconds(offset);
        cs_storage::WarStanding {
            points: delta.into(),
            points_month: delta.into(),
            month_period: realm.year() * 12 + i32::from(u8::from(realm.month())),
            ..Default::default()
        }
    };
    let (mut a, a_level) = join(A, GmLevel::Player, [x - 1.0, y, z], Default::default()).await;
    let (mut b, b_level) = join(B, GmLevel::Player, [x - 1.0, y, z + 0.6], grant).await;
    if gm_points {
        gm.require_gm(zone, &format!("points {B} {delta}")).await;
        b.receive(zone, "WAR-042 SelfStats", |msg| match msg {
            ServerMessage::SelfStats(stats)
                if [Some(stat), monthly].into_iter().flatten().all(|id| {
                    stats
                        .stats
                        .iter()
                        .any(|stat| (stat.id, stat.value) == (id, delta))
                }) =>
            {
                Some(())
            }
            _ => None,
        })
        .await;
    }
    for (peer, current) in [(&mut a, a_level), (&mut b, b_level)] {
        if current != level {
            let command = format!("level {level} {}", peer.name);
            let result = timeout(WAIT, async {
                loop {
                    let result = gm.gm(zone, &command).await;
                    if result.ok || result.text != "an item transfer is pending" {
                        break result;
                    }
                    sleep(Duration::from_millis(500)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{} still has a pending event during GM level setup", peer.name));
            assert!(result.ok, "{command}: {result:?}");
            let entity = peer.entity;
            let actual = peer
                .receive(zone, "GM LevelChange", |msg| match msg {
                    ServerMessage::LevelChange(change) if change.id == entity && change.own.is_some() => {
                        Some(change.level)
                    }
                    _ => None,
                })
                .await;
            assert_eq!(actual, level, "{} GM level", peer.name);
        }
    }
    let mut session = Session {
        zone,
        scenario,
        db,
        rules: Rules::load(content),
        a,
        b,
        gm,
        money: [0, 0],
        stat,
        monthly_stat: monthly,
        initial_counter: delta.try_into().unwrap(),
        counter: delta.try_into().unwrap(),
        points: 0,
        clan: None,
    };
    for peer in [&session.a, &session.b] {
        assert_eq!(
            uint(&zone.view(peer).await, "level"),
            u64::from(level),
            "{} live level",
            peer.name
        );
    }
    session.check("entry and point grant").await;
    ranks.record_initial_pages(&mut session).await;
    session.social(npc.map(|(entity, _)| entity)).await;
    ranks.play(&mut session).await;

    let Session { a, b, gm, money, .. } = session;
    let ids = [a.id, b.id];
    let traces = [a, b].map(|peer| acceptance_trace(peer.trace));
    drop(gm);
    server.shutdown().await.unwrap();
    let saved = SqliteStorage::open_default(&path).unwrap();
    for (id, expected) in ids.into_iter().zip(money) {
        assert_eq!(saved.load_character(id).unwrap().unwrap().state.money, expected);
    }
    traces
}

fn acceptance_trace(trace: Vec<ServerMessage>) -> Vec<ServerMessage> {
    trace
        .into_iter()
        .filter_map(|mut msg| match &mut msg {
            ServerMessage::RankingPage(page) => {
                // Each actual UTC stamp is checked against the advancing clock.
                page.computed = u64::from(page.computed != 0);
                Some(msg)
            }
            ServerMessage::MailList(list) => {
                for letter in &mut list.letters {
                    // Mail persists wall-clock time. Keep the expiry duration.
                    letter.expires -= letter.sent;
                    letter.sent = 0;
                }
                Some(msg)
            }
            ServerMessage::InventoryUpdate(update) => {
                for item in update
                    .changes
                    .iter_mut()
                    .filter_map(|change| change.inst.as_mut())
                {
                    item.expires = item.expires.map(|_| 0);
                }
                Some(msg)
            }
            ServerMessage::MailBody(body) => {
                if let Some(item) = &mut body.item {
                    item.expires = item.expires.map(|_| 0);
                }
                Some(msg)
            }
            ServerMessage::NpcMenu(_)
            | ServerMessage::ClanCreateOpen(_)
            | ServerMessage::ClanInfo(_)
            | ServerMessage::ClanRelations(_)
            | ServerMessage::ClanInvited(_)
            | ServerMessage::ClanEvent(_)
            | ServerMessage::ClanPoints(_)
            | ServerMessage::SelfStats(_)
            | ServerMessage::EntitySocial(_)
            | ServerMessage::SocialResult(_)
            | ServerMessage::SymbolAllowed(_)
            | ServerMessage::ClanSymbol(_)
            | ServerMessage::MailNotify(_)
            | ServerMessage::RoomState(_)
            | ServerMessage::RoomEvent(_)
            | ServerMessage::RoomLine(_) => Some(msg),
            _ => None,
        })
        .collect()
}

async fn replay(release: &BuiltRelease, external: Option<&Path>, scenario: &Scenario) {
    let first = run(release, external, scenario).await;
    let second = run(release, external, scenario).await;
    for ((left, right), name) in first.iter().zip(&second).zip([A, B]) {
        assert_eq!(left.len(), right.len(), "T-CSS-20 {name} trace length");
        for (index, (left, right)) in left.iter().zip(right).enumerate() {
            assert_eq!(left, right, "T-CSS-20 {name} trace packet {index}");
        }
    }
}

#[tokio::test]
async fn t_css_20_m11_exit_bot_session() {
    for npc in [true, false] {
        replay(&fixture::release(npc), None, &Scenario::synthetic(npc)).await;
    }
    if let Some((root, scenario)) = Scenario::external() {
        replay(&fixture::release(true), Some(&root), &scenario).await;
    } else {
        eprintln!("T-CSS-20 packaged release skipped: CS_M11_EXIT_RELEASE is unset");
    }
}
