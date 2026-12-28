//! T-WAR-16, the M12 headless server exit (TST-004).

#![allow(clippy::panic, reason = "acceptance failures identify the scripted step")]

mod fixture;
mod interactions;
mod scenario;
mod war;

use std::cell::RefCell;

use cs_bot::{
    BotTls,
    proto::{self as p, ClientMessage as C, ServerMessage as S},
};
use cs_server::{
    config::{ElectionSchedule, SiegeSchedule},
    content::ContentBundle,
    server::{CombatTestCommand as Cmd, CombatTestReply as Reply},
};
use cs_storage::{CharId, ZoneId};
use tokio::time::{sleep, timeout};

use crate::{
    m6_exit::{profile_release, profile_world},
    m9_exit::starting_character,
    zone_network::war::scripted::{Peer, Player},
};

use super::*;
use scenario::{Env, Npc, Scenario, skip};

const WORLD: u16 = 1;
const START: i64 = 0; // Thursday 00:00 UTC, also the siege registration start.
const NAMES: [&str; 8] = [
    "AmberA", "AmberB", "AmberC", "AmberD", "BirchA", "BirchB", "BirchC", "BirchD",
];
const CLANS: [&str; 2] = ["Amber", "Birch"];
const GUIDE: &str = "ExitGuide";

struct Bot {
    peer: Peer,
    zone: ZoneId,
    entity: p::EntityId,
    position: [f32; 3],
}

impl Bot {
    async fn send(&mut self, realm: &Realm, step: &str, request: C, response: impl Fn(&S) -> bool) -> S {
        self.peer.bot.send(request).unwrap();
        realm.receive(self, step, response).await
    }

    async fn arrival(&mut self, zone: ZoneId, since: usize) {
        if self.zone == zone {
            let matches = |msg: &S| matches!(msg, S::Teleport(_));
            let received = self.peer.trace[since..].iter().find(|msg| matches(msg)).cloned();
            let message = match received {
                Some(message) => message,
                None => self.peer.until("GM placement", matches).await,
            };
            let S::Teleport(at) = message else { unreachable!() };
            self.position = at.position;
        } else {
            self.transfer_after(zone, since).await;
        }
    }

    async fn transfer(&mut self, zone: ZoneId) {
        self.transfer_after(zone, self.peer.trace.len()).await;
    }

    async fn transfer_after(&mut self, zone: ZoneId, since: usize) {
        let matches = |msg: &S| matches!(msg, S::ZoneChange(_));
        let received = self.peer.trace[since..].iter().find(|msg| matches(msg)).cloned();
        let message = match received {
            Some(message) => message,
            None => self.peer.until("zone transfer", matches).await,
        };
        let S::ZoneChange(change) = message else {
            unreachable!()
        };
        assert_eq!(change.zone, zone, "zone transfer destination");
        self.position = change.position;
        self.zone = zone;
        self.peer.ready(zone).await;
    }
}

struct Realm {
    server: Server,
    clock: Arc<ManualClock>,
    scenario: Scenario,
    label: &'static str,
    spawned_npcs: RefCell<BTreeMap<(ZoneId, u32), p::EntitySpawn>>,
}

impl Realm {
    fn content(&self) -> &ContentBundle {
        self.server.content()
    }

    async fn command(&self, zone: ZoneId, command: Cmd) -> Reply {
        timeout(WAIT, self.server.test_combat(WORLD, zone, command))
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("test command refused in zone {zone}"))
    }

    async fn receive(&self, bot: &mut Bot, step: &str, matches: impl Fn(&S) -> bool) -> S {
        let zone = bot.zone;
        tokio::select! {
            result = bot.peer.until(step, matches) => result,
            () = async {
                loop {
                    self.command(zone, Cmd::AdvanceTicks(1)).await;
                    sleep(Duration::from_millis(2)).await;
                }
            } => unreachable!(),
        }
    }

    async fn state(&self, bot: &Bot) -> CharacterState {
        self.server
            .storage()
            .load_character(bot.peer.player.id)
            .unwrap()
            .await
            .unwrap()
            .unwrap()
            .state
    }

    async fn join(&self, tls: &BotTls, player: Player) -> Bot {
        let mut bot = timeout(WAIT, profile_world(&self.server, tls, &player.name))
            .await
            .unwrap();
        let entry = timeout(WAIT, bot.select_character(player.id.0))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(entry.self_state.nation, player.nation);
        assert_eq!(entry.self_state.level, self.scenario.level);
        let mut peer = Peer::new(bot, player, record);
        peer.ready(entry.zone).await;
        Bot {
            peer,
            zone: entry.zone,
            entity: entry.entity,
            position: entry.position,
        }
    }

    async fn place(&self, guide: &mut Bot, bot: &mut Bot, zone: ZoneId, [x, z]: [f32; 2]) {
        self.guide_to(guide, zone, [x, z]).await;
        let since = bot.peer.trace.len();
        guide.peer.gm(&format!("summon {}", bot.peer.player.name)).await;
        bot.arrival(zone, since).await;
        assert!(
            bot.position == guide.position,
            "GM placement coordinates in zone {zone}"
        );
    }

    async fn leave_battlefield(&self, guide: &mut Bot) {
        let zone = self.scenario.start[0];
        let [x, _, z] = self.content().hosted_zones[&zone].data.start.position;
        self.guide_to(guide, zone, [x, z]).await;
    }

    async fn guide_to(&self, guide: &mut Bot, zone: ZoneId, [x, z]: [f32; 2]) {
        let since = guide.peer.trace.len();
        guide.peer.gm(&format!("goto {zone} {x} {z}")).await;
        guide.arrival(zone, since).await;
    }

    async fn unprotect(&self, bot: &Bot) {
        assert!(matches!(
            self.command(bot.zone, Cmd::Protect(bot.entity, false)).await,
            Reply::Applied
        ));
    }

    async fn kill(&self, attacker: &mut Bot, target: p::EntityId, player: bool) {
        attacker.peer.bot.attack_start(target).unwrap();
        attacker.peer.finish_stream().await;
        for _ in 0..150 {
            self.command(attacker.zone, Cmd::AdvanceTicks(20)).await;
            let defeated = if player {
                matches!(
                    self.server
                        .test_combat(WORLD, attacker.zone, Cmd::PlayerVitals(target))
                        .await,
                    None | Some(Reply::PlayerVitals { hp: 0, .. })
                )
            } else {
                // The objective can despawn immediately after the lethal strike.
                matches!(
                    self.server
                        .test_combat(WORLD, attacker.zone, Cmd::Inspect(target))
                        .await,
                    None | Some(Reply::Npc { hp: 0, .. })
                )
            };
            if defeated {
                attacker
                    .peer
                    .until(
                        "combat death",
                        |msg| matches!(msg, S::Death(dead) if dead.id == target),
                    )
                    .await;
                return;
            }
        }
        panic!(
            "combat could not defeat entity {target} in zone {}",
            attacker.zone
        );
    }

    async fn open_service_zone(&self, guide: &mut Bot, zone: ZoneId) {
        let wars = scenario::records::<scenario::War>(self.content(), "war.definitions");
        if !wars.iter().any(|war| war.zones.contains(&zone)) {
            return;
        }
        let state = war::stored(self).await;
        if state.instances.iter().any(|row| {
            row.state == cs_storage::WarPhase::Open
                && wars
                    .iter()
                    .any(|war| war.id == row.war && war.zones.contains(&zone))
        }) {
            return;
        }
        let war = wars
            .iter()
            .find(|war| war.kind != "siege" && war.zones.contains(&zone))
            .unwrap_or_else(|| panic!("zone {zone} requires an active siege for service access"));
        if war.kind == "event" {
            self.scenario.env.check("WAVE_WAR", war.id);
            self.scenario.env.check("WAVE_ZONE", zone);
        }
        guide.peer.gm(&format!("war open {}", war.id)).await;
        war::wait_war(self, war.id, |row| row.state == cs_storage::WarPhase::Open).await;
    }

    async fn clear_siege_zones(&self, guide: &mut Bot, bots: &mut [Bot], siege: &scenario::War) {
        let wars = scenario::records::<scenario::War>(self.content(), "war.definitions");
        let active = war::stored(self).await;
        for war in wars
            .iter()
            .filter(|war| war.id != siege.id && war.zones.iter().any(|zone| siege.zones.contains(zone)))
        {
            if !active
                .instances
                .iter()
                .any(|row| row.war == war.id && row.state == cs_storage::WarPhase::Open)
            {
                continue;
            }
            for bot in bots.iter_mut().filter(|bot| war.zones.contains(&bot.zone)) {
                let side = usize::from(bot.peer.player.nation == self.scenario.nations[1]);
                let zone = self.scenario.start[side];
                let [x, _, z] = self.content().hosted_zones[&zone].data.start.position;
                self.place(guide, bot, zone, [x, z]).await;
            }
            self.leave_battlefield(guide).await;
            guide.peer.gm(&format!("war end {}", war.id)).await;
            war::wait_war(self, war.id, |row| row.state == cs_storage::WarPhase::Closed).await;
        }
    }

    async fn interact(
        &self,
        guide: &mut Bot,
        bot: &mut Bot,
        npc: &Npc,
        step: &str,
        response: impl Fn(&S) -> bool,
    ) -> (p::EntityId, S) {
        self.open_service_zone(guide, npc.zone).await;
        let id = if let Some(at) = npc.spawn_at {
            let key = (npc.zone, npc.template);
            let existing = self
                .spawned_npcs
                .borrow()
                .get(&key)
                .map(|spawn| (spawn.id, spawn.position));
            if let Some((id, [x, _, z])) = existing {
                self.place(guide, bot, npc.zone, [x, z]).await;
                id
            } else {
                self.place(guide, bot, npc.zone, at).await;
                guide.peer.gm(&format!("spawn {}", npc.template)).await;
                let S::EntitySpawn(spawn) = self
                    .receive(bot, "GM service NPC spawn", |msg| {
                        matches!(msg, S::EntitySpawn(spawn)
                        if spawn.kind == p::EntityKind::Npc && spawn.template == npc.template)
                    })
                    .await
                else {
                    unreachable!()
                };
                assert_eq!(spawn.position, bot.position, "GM service NPC placement");
                println!(
                    "T-WAR-16 {} {step}: spawned NPC template {} in zone {}",
                    self.label, npc.template, npc.zone
                );
                let id = spawn.id;
                self.spawned_npcs.borrow_mut().insert(key, spawn);
                id
            }
        } else {
            let Reply::NpcSpawn { id, position, .. } =
                self.command(npc.zone, Cmd::SpawnedNpc(npc.template)).await
            else {
                panic!("NPC template {} unavailable in zone {}", npc.template, npc.zone)
            };
            self.place(guide, bot, npc.zone, [position[0], position[2]]).await;
            id
        };
        bot.peer.bot.interact(id).unwrap();
        for &(menu, choice) in &npc.menu {
            loop {
                let msg = self
                    .receive(bot, step, |msg| matches!(msg, S::NpcMenu(_) | S::NpcQuestList(_)))
                    .await;
                match msg {
                    S::NpcQuestList(list) => {
                        assert_eq!(list.npc, id);
                        bot.peer
                            .bot
                            .send(C::NpcQuestChoose(p::NpcQuestChoose { npc: id, quest: 0 }))
                            .unwrap();
                    }
                    S::NpcMenu(open) => {
                        assert_eq!((open.npc, open.menu), (id, menu), "{step} menu IDs");
                        break;
                    }
                    _ => unreachable!(),
                }
            }
            bot.peer.bot.npc_menu_choice(id, menu, choice).unwrap();
        }
        loop {
            let msg = self
                .receive(bot, step, |msg| {
                    response(msg) || matches!(msg, S::NpcQuestList(_))
                })
                .await;
            if let S::NpcQuestList(list) = msg {
                assert_eq!(list.npc, id);
                bot.peer
                    .bot
                    .send(C::NpcQuestChoose(p::NpcQuestChoose { npc: id, quest: 0 }))
                    .unwrap();
            } else {
                return (id, msg);
            }
        }
    }
}

fn record(msg: &S) -> bool {
    matches!(
        msg,
        S::WarState(_)
            | S::Notice(_)
            | S::Timer(_)
            | S::Board(_)
            | S::ElectionReply(_)
            | S::RulerOpen(_)
            | S::TreasuryReply(_)
            | S::RulerCommandResult(_)
            | S::SiegeOpen(_)
            | S::SiegeReply(_)
            | S::ArenaList(_)
            | S::CastleOwner(_)
            | S::ShopOpen(_)
            | S::ItemResult(_)
            | S::DuelState(_)
            | S::ZoneChange(_)
            | S::ZoneEntered(_)
            | S::Teleport(_)
            | S::Death(_)
            | S::PartyInvited(_)
            | S::PartyInfo(_)
            | S::PartyResult(_)
    ) || matches!(msg, S::InventoryUpdate(update) if update.reason == p::InventoryReason::War)
        || matches!(msg, S::EntityStanding(update) if update.standing.title != 0)
}

enum Charter {
    Direct,
    Npc(Npc),
    Seeded,
}

impl Charter {
    fn discover(content: &ContentBundle) -> Self {
        if content.profile.bool("clans.create_npc") != Some(true) {
            return Self::Direct;
        }
        let zones = scenario::ids::<ZoneId>(content, "clans.create_zones");
        scenario::npc(
            content,
            scenario::Action {
                name: "clan_create",
                arg: None,
                through: None,
            },
            None,
            |zone| zones.is_empty() || zones.contains(&zone),
            None,
            None,
        )
        .map_or(Self::Seeded, Self::Npc)
    }
}

fn seed_charter(db: &SqliteStorage, content: &ContentBundle, founder: &Player, name: &str) {
    use cs_storage::{
        clans,
        world::{WorldRequest, WorldResponse},
    };

    let character = db.load_character(founder.id).unwrap().unwrap();
    let chief = clans::Member {
        character: character.id,
        clan: 0,
        name: character.name,
        level: character.state.level,
        class: character.class,
        duty: scenario::int(content, "clans.chief_duty"),
        joined: START,
        donated: 0,
        last_online: START,
        note: String::new(),
    };
    let clan = clans::Clan::new(
        founder.nation,
        name.into(),
        founder.id,
        scenario::int(content, "clans.create_tier"),
        scenario::int(content, "clans.grade_max"),
        START,
    );
    let response = db
        .world_request(&WorldRequest::Clan(Box::new(clans::Request::Create {
            world: WORLD,
            clan,
            chief,
            payment: None,
        })))
        .unwrap();
    assert!(
        matches!(response, WorldResponse::Clan(clans::Response::Created(_))),
        "could not seed clan charter for nation {}",
        founder.nation
    );
}

fn roster(
    config: &ServerConfig,
    content: &ContentBundle,
    setup: &Scenario,
    charter: &Charter,
) -> Vec<Player> {
    let mut names = Vec::from(NAMES);
    names.push(GUIDE);
    login_network::seed(config, &names);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let money = setup.env.get("SHOPPER_COINS").unwrap_or_else(|| {
        let fee = setup.siege.as_ref().map_or(0, |(castle, _)| castle.fee);
        fee.saturating_add(scenario::int(content, "clans.create_cost"))
            .saturating_mul(2)
            .max(1000)
            .min(scenario::int(content, "inventory.money_max"))
    });
    let players: Vec<_> = names
        .into_iter()
        .enumerate()
        .map(|(index, name)| {
            let side = usize::from((4..8).contains(&index));
            let zone = setup.start[side];
            let nation = setup.nations[side];
            let is_guide = name == GUIDE;
            let gm = if is_guide { setup.gm } else { GmLevel::Player };
            let at = content.hosted_zones[&zone].data.start.position;
            let setup_character = starting_character(content, zone, nation, name, gm, at);
            let account = db.get_account_by_name(name).unwrap().unwrap();
            db.set_gm_level(account.id, gm).unwrap();
            let id = db
                .create_character(&NewCharacter {
                    account_id: account.id,
                    world: WORLD,
                    slot: 0,
                    name: name.into(),
                    nation,
                    race: setup_character.race,
                    class: setup_character.class,
                    appearance: Vec::new(),
                    state: CharacterState {
                        zone,
                        level: setup.level,
                        position: at,
                        hp: if side == 0 && index != 3 { u32::MAX } else { 1 },
                        mp: u32::MAX,
                        stats: setup_character.stats,
                        money,
                        standing: cs_storage::WarStanding {
                            points: 20,
                            points_month: 20,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                })
                .unwrap()
                .id;
            Player {
                name: name.into(),
                id,
                nation,
                enters_war: !is_guide,
            }
        })
        .collect();
    if matches!(charter, Charter::Seeded) {
        for (side, clan) in CLANS.into_iter().enumerate() {
            seed_charter(&db, content, &players[side * 4 + 1], clan);
        }
    }
    players
}

async fn clans(realm: &Realm, guide: &mut Bot, bots: &mut [Bot], charter: &Charter) -> [u32; 2] {
    let service = realm.server.clans(WORLD).unwrap();
    // Let each periodic ranking finish its first scheduled computation before the GM
    // requests the fresh standings. A scheduled computation holds the same writer.
    let scheduled: Vec<u8> = scenario::rows(realm.content(), "rankings")
        .filter(|row| {
            scenario::number::<u32>(*row, "every").is_some_and(|every| every != 0)
                && !matches!(row.get("at_midnight"), Some(cs_formats::table::Value::Bool(true)))
        })
        .filter_map(|row| scenario::number(row, "id"))
        .collect();
    timeout(WAIT, async {
        while scheduled
            .iter()
            .any(|&ranking| service.ranking_computed_for_test(ranking).is_none())
        {
            realm.command(guide.zone, Cmd::AdvanceTicks(1)).await;
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("initial ranking computation");
    let standings: std::collections::BTreeSet<u8> = [
        realm.scenario.ranking,
        realm
            .content()
            .profile
            .int("ruler.senator_ranking")
            .and_then(|id| id.try_into().ok()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let points_for_rank = scenario::rows(realm.content(), "rankings")
        .filter(|row| {
            scenario::number(*row, "id").is_some_and(|id| standings.contains(&id))
                && scenario::text(*row, "score") == Some("points")
        })
        .filter_map(|row| scenario::number::<u64>(row, "min_score"))
        .max();
    let starting_points = realm.scenario.env.get::<u64>("CLAN_POINTS").or(points_for_rank);
    let mut ids = [0; 2];
    for (side, clan) in CLANS.into_iter().enumerate() {
        let [chief, founder] = [side * 4, side * 4 + 1];
        match charter {
            Charter::Npc(npc) => {
                realm
                    .interact(guide, &mut bots[founder], npc, "clan create", |msg| {
                        matches!(msg, S::ClanCreateOpen(_))
                    })
                    .await;
                bots[founder]
                    .peer
                    .bot
                    .clan_create(p::ClanCreate { name: clan.into() })
                    .unwrap();
            }
            Charter::Direct => bots[founder]
                .peer
                .bot
                .confirm_social_clan_create(clan.into())
                .unwrap(),
            Charter::Seeded => {}
        }
        if !matches!(charter, Charter::Seeded) {
            let S::SocialResult(reply) = realm.receive(&mut bots[founder], "clan creation",
                |msg| matches!(msg, S::SocialResult(result) if result.action == p::SocialAction::ClanCreate)).await
                else { unreachable!() };
            assert_eq!(
                reply.code,
                p::SocialCode::Ok,
                "clan create for nation {}",
                realm.scenario.nations[side]
            );
        }
        guide
            .peer
            .gm(&format!("clan add {clan} {} 2", NAMES[chief]))
            .await;
        guide
            .peer
            .gm(&format!("clan chief {clan} {}", NAMES[chief]))
            .await;
        if let Some(points) = starting_points {
            guide.peer.gm(&format!("clan points {clan} {points}")).await;
        }
        let member = service.membership(bots[chief].peer.player.id).unwrap();
        ids[side] = member.clan;
    }
    for ranking in standings {
        guide.peer.gm(&format!("ranking compute {ranking}")).await;
    }
    if let Some(ranking) = realm.scenario.ranking {
        use cs_server::clans::api::RankingSubject;
        if realm.scenario.war.as_ref().is_some_and(|war| war.commanders > 0) {
            for (side, clan) in ids.into_iter().enumerate() {
                let place = service
                    .ranking_place(ranking, RankingSubject::Clan(clan))
                    .unwrap_or_else(|| panic!("clan {clan} is absent from ranking {ranking}"));
                assert_eq!(
                    place.nation, realm.scenario.nations[side],
                    "clan {clan} ranking {ranking}"
                );
                assert!(place.place > 0, "clan {clan} has no place in ranking {ranking}");
            }
        }
    } else if realm.scenario.war.as_ref().is_some_and(|war| war.commanders > 0) {
        panic!("nation war has commanders but no clan ranking");
    }
    ids
}

type Stream = Vec<Vec<(u16, Vec<u8>)>>;

async fn run(
    config: ServerConfig,
    tls: BotTls,
    content: &ContentBundle,
    setup: Scenario,
    label: &'static str,
) -> Stream {
    let mut config = config;
    config.manual_zone_ticks_for_test = true;
    config.worlds[0].simulation_seed = Some(setup.seed);
    config.worlds[0].outbound_capacity = 4096;
    config.login.password_hash.memory_kib = 1024;
    config.limits.max_connections_per_ip = 32;
    config.limits.new_connections_per_ip_per_minute = 64;
    config.limits.ping_interval = Duration::from_secs(600);
    config.limits.idle_timeout = Duration::from_secs(3600);
    config.limits.rate_gm_burst = 128;
    config.limits.rate_war_burst = 128;
    config.limits.rate_items_burst = 128;
    config.limits.rate_other_burst = 128;
    config.war.election = Some(ElectionSchedule::new("month", 8, "00:00").unwrap());
    if let Some((castle, _)) = &setup.siege {
        config.war.siege.insert(
            castle.id,
            SiegeSchedule::new((4, "00:00"), (4, "00:30"), (4, "00:31")).unwrap(),
        );
    }
    let clock = config.war.set_clock_for_test(START);
    let charter = Charter::discover(content);
    if matches!(charter, Charter::Seeded) {
        skip(
            label,
            "clan charter interaction",
            "no NPC action clan_create; seeded founder charter",
        );
    }
    let players = roster(&config, content, &setup, &charter);
    let server = Server::start(config).await.unwrap_or_else(|error| {
        if label == "synthetic" {
            panic!("synthetic server setup: {error}");
        }
        panic!(
            "T-WAR-16 {label} server setup failed ({})",
            crate::m13_exit::start_error_summary(&error)
        );
    });
    let realm = Realm {
        server,
        clock,
        scenario: setup,
        label,
        spawned_npcs: RefCell::default(),
    };
    let mut bots = Vec::new();
    for player in players {
        bots.push(realm.join(&tls, player).await);
    }
    let mut guide = bots.pop().unwrap();
    let mut staged = false;
    let election = interactions::election_npc(&realm);
    let clan_ids = if realm.scenario.war.is_some() || realm.scenario.siege.is_some() || election.is_some() {
        clans(&realm, &mut guide, &mut bots, &charter).await
    } else {
        [0; 2]
    };
    staged |= war::run(&realm, &mut guide, &mut bots, clan_ids).await;
    staged |= interactions::ruler(&realm, &mut guide, &mut bots, election).await;
    staged |= interactions::siege(&realm, &mut guide, &mut bots, clan_ids[0]).await;
    staged |= interactions::arenas(&realm, &mut guide, &mut bots[0]).await;
    staged |= interactions::duel(&realm, &mut guide, &mut bots).await;
    assert!(
        staged,
        "T-WAR-16 {label} release could not stage any session step"
    );
    let mut stream = Vec::new();
    for bot in bots.iter_mut().chain(std::iter::once(&mut guide)) {
        bot.peer.finish_stream().await;
        stream.push(
            bot.peer
                .trace
                .drain(..)
                .map(|msg| (msg.id(), msg.encode(p::PROTOCOL_VERSION.minor).unwrap()))
                .collect(),
        );
    }
    realm.server.shutdown().await.unwrap();
    stream
}

#[tokio::test]
async fn t_war_16_m12_exit_bot_session() {
    let release = fixture::synthetic();
    // WAR-081 (Q-2490): the same session with duels that only move.
    let moving = fixture::synthetic_move();
    let packaged = std::env::var_os("CS_M12_EXIT_RELEASE").map(PathBuf::from);
    for (label, root) in [
        ("synthetic", release.root.as_path()),
        ("synthetic-move", moving.root.as_path()),
    ]
    .into_iter()
    .chain(packaged.as_deref().map(|path| ("packaged", path)))
    {
        let env = Env(label == "packaged");
        let mut streams = Vec::new();
        for _ in 0..2 {
            let (_work, _, mut config, tls) = login_network::fixture(&release);
            profile_release(&mut config.content, root);
            if config.content.realm_file.is_some() {
                config.content.release_dir = Some(root.to_owned());
            }
            let content = content::load_content(&config.content).unwrap_or_else(|error| {
                if !env.0 {
                    panic!("synthetic fixture: {error}");
                }
                let error = cs_server::server::ServerError::from(error);
                panic!(
                    "T-WAR-16 packaged content failed ({})",
                    crate::m13_exit::start_error_summary(&error)
                );
            });
            let setup = Scenario::new(&content, env);
            println!(
                "T-WAR-16 {label} nations {:?}, war {:?}, zone {:?}, castle {:?}, duel zone {:?}",
                setup.nations,
                setup.war.as_ref().map(|war| war.id),
                setup.zone,
                setup.siege.as_ref().map(|(castle, _)| castle.id),
                setup.duel
            );
            streams.push(run(config, tls, &content, setup, label).await);
        }
        for (index, (a, b)) in streams[0].iter().zip(&streams[1]).enumerate() {
            assert_eq!(a.len(), b.len(), "T-WAR-16 {label} peer {index} message count");
            for (packet, (a, b)) in a.iter().zip(b).enumerate() {
                assert!(
                    a == b,
                    "T-WAR-16 {label} peer {index} packet {packet} differed (IDs {} and {})",
                    a.0,
                    b.0
                );
            }
        }
        println!("T-WAR-16 {label} replay passed");
    }
    if packaged.is_none() {
        skip("packaged", "profile", "CS_M12_EXIT_RELEASE is unset");
    }
}
