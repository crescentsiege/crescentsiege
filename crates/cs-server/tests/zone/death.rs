use cs_bot::proto::{
    Death, EntityId, EntitySpawn, LevelChange, Respawn, SelfStats, ZoneChange,
    entity_state_bits::{DEAD, PROTECTED},
};
use cs_formats::walk::{Flags, WalkGrid};
use cs_pack_core::{AssetKind, Role as AssetRole};
use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply};

use super::*;

#[path = "party.rs"]
mod party;

#[path = "progression.rs"]
mod progression;

const HZ: u64 = 20;
const START: &str = "format = 1\nstart = { position = [4.0, 1.0, 4.0], heading = 0.1 }\n";
fn death_release(mut overrides: ReleaseOverrides<'_>) -> BuiltRelease {
    if overrides
        .extra_files
        .contains_key("profile/world/quests_party.toml")
    {
        overrides
            .extra_files
            .entry("profile/level.toml")
            .or_insert("max=20");
    }
    let mut parts = vec!["looks"];
    parts.extend(overrides.extra_files.keys().filter_map(|id| {
        let part = id.strip_prefix("profile/")?.strip_suffix(".toml")?;
        (!part.contains('/')).then_some(part)
    }));
    if overrides
        .extra_files
        .contains_key("profile/world/quests_party.toml")
        && !parts.contains(&"quests_party")
    {
        parts.push("quests_party");
    }
    let manifest =
        format!("name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = {parts:?}\n");
    let extra_files = std::iter::once(("profile/profile.toml", manifest.as_str()))
        .chain(overrides.extra_files)
        .collect();
    build_synthetic_release(ReleaseOverrides {
        extra_files,
        ..overrides
    })
}

struct Fixture {
    server: Server,
    database: PathBuf,
    tls: BotTls,
    _temp: TempDir,
}

impl Fixture {
    async fn start(release: &BuiltRelease, players: &[(&str, u16)]) -> (Self, Vec<CharId>) {
        Self::start_with(release, players, |_| {}).await
    }

    /// Like `start`, with `edit` applied to every seeded character's saved state before the server starts.
    async fn start_with(
        release: &BuiltRelease,
        players: &[(&str, u16)],
        edit: impl Fn(&mut cs_storage::CharacterState),
    ) -> (Self, Vec<CharId>) {
        let (temp, _, mut config, tls) = fixture(release);
        config.worlds[0].tick_rate_hz = HZ as u16;
        config.worlds[0].simulation_seed = Some(19);
        config.manual_zone_ticks_for_test = true;
        config.limits.rate_combat_burst = 64;
        config.login.password_hash.memory_kib = 1024;
        seed(
            &config,
            &players.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        );
        let database = config.storage.path.clone();
        let db = SqliteStorage::open_default(&database).unwrap();
        let ids = players
            .iter()
            .map(|&(name, zone)| {
                let id = setup(&db, name, name, zone, [6.0, 0.1875, 4.0]);
                let mut character = db.load_character(id).unwrap().unwrap();
                character.state.heading = 0.75;
                character.state.level = 3;
                character.state.experience = 25;
                edit(&mut character.state);
                db.save_character_state(id, &character.state).unwrap();
                id
            })
            .collect();
        drop(db);
        (
            Self {
                server: Server::start(config).await.unwrap(),
                database,
                tls,
                _temp: temp,
            },
            ids,
        )
    }

    async fn login(&self, name: &str, id: CharId) -> (Bot, EnterWorld, Vec<EntitySpawn>) {
        let mut bot = world(&self.server, self.tls.clone(), name).await;
        let entry = bot.select_character(id.0).await.unwrap();
        let near = bot.zone_ready(entry.zone).await.unwrap().entities;
        (bot, entry, near)
    }

    async fn command(&self, zone: u16, command: Command) -> Option<Reply> {
        self.server.test_combat(WORLD, zone, command).await
    }

    async fn advance(&self, zone: u16, ticks: u64) {
        assert!(matches!(
            self.command(zone, Command::AdvanceTicks(ticks)).await,
            Some(Reply::TickTimes { .. })
        ));
    }

    async fn apply(&self, zone: u16, command: Command) {
        assert!(matches!(self.command(zone, command).await, Some(Reply::Applied)));
    }

    async fn player(&self, zone: u16, id: EntityId) -> (u32, u32, u32) {
        let Some(Reply::PlayerVitals { hp, mp, state }) = self.command(zone, Command::PlayerVitals(id)).await
        else {
            unreachable!()
        };
        (hp, mp, state)
    }
}

async fn receive<T>(bot: &mut Bot, mut pick: impl FnMut(ServerMessage) -> Option<T>) -> T {
    timeout(WAIT, async {
        loop {
            if let Some(value) = pick(bot.recv().await.unwrap()) {
                return value;
            }
        }
    })
    .await
    .unwrap()
}

async fn death(bot: &mut Bot, id: EntityId) -> Death {
    receive(bot, |message| match message {
        ServerMessage::Death(death) if death.id == id => Some(death),
        _ => None,
    })
    .await
}

async fn request_respawn(bot: &mut Bot, old_zone: u16, new_zone: u16) -> (Respawn, Vec<EntitySpawn>) {
    bot.respawn_request().unwrap();
    let mut entities = Vec::new();
    let change = if old_zone != new_zone {
        let change: ZoneChange = receive(bot, |msg| match msg {
            ServerMessage::ZoneChange(change) => Some(change),
            _ => None,
        })
        .await;
        assert_eq!(change.zone, new_zone);
        entities = bot.zone_ready(new_zone).await.unwrap().entities;
        Some(change)
    } else {
        None
    };
    let respawn = receive(bot, |message| match message {
        ServerMessage::Respawn(respawn) => Some(respawn),
        ServerMessage::ZoneChange(change) => unreachable!("unexpected zone change {change:?}"),
        _ => None,
    })
    .await;
    if let Some(change) = change {
        assert_eq!(
            (change.position, change.heading),
            (respawn.position, respawn.heading)
        );
    }
    assert_eq!(respawn.zone, new_zone);
    (respawn, entities)
}

async fn without(bot: &mut Bot, unwanted: impl Fn(&ServerMessage) -> bool) {
    session_barrier(bot, unwanted).await;
}

async fn npc_respawn(bot: &mut Bot) -> EntitySpawn {
    receive(bot, |message| match message {
        ServerMessage::EntitySpawn(spawn) => Some(spawn),
        ServerMessage::EntityDespawn(gone) => unreachable!("unexpected despawn {gone:?}"),
        _ => None,
    })
    .await
}

const NPCS: &str = "
[[row]]
id = 1
nation = 2
[[row]]
id = 2
nation = 2
[[row]]
id = 3
nation = 2
[[row]]
id = 4
nation = 2
[[row]]
id = 5
nation = 2
";
const NPC_SPAWNS: &str = "
walk_grid = 'zones/death.cswalk'
[[spawn]]
template = 1
area = { rect = [5.1, 4.3, 20.9, 4.6] }
respawn = 0.25
heading = 'random'
[[spawn]]
template = 2
area = { rect = [7.1, 6.2, 20.9, 6.3] }
placement = 'first'
respawn = 7.0
heading = 0.6
[[spawn]]
template = 3
position = [7.0, 0.0, 5.0]
respawn_mode = 'once'
respawn = 1.0
[[spawn]]
template = 4
position = [8.0, 0.0, 5.0]
respawn_mode = 'never'
respawn = 1.0
[[spawn]]
template = 5
area = { rect = [12.3, 14.2, 18.9, 14.3] }
respawn = 8.0
heading = 0.7
";

#[tokio::test]
async fn t_wld_13_corpse_timers_and_respawn_placement() {
    for seconds in [0.0, 5.0] {
        let npc = format!("corpse_time = {seconds:.1}\n");
        let spawns = format!("{START}{NPC_SPAWNS}");
        // The grid ends before the blocked spawn's area.
        let grid = WalkGrid::new([0.0, 0.0], 1.0, 24, 10, Flags::default(), vec![1; 240]).unwrap();
        let release = death_release(ReleaseOverrides {
            extra_files: BTreeMap::from([
                ("profile/npc.toml", npc.as_str()),
                (
                    "profile/spawn.toml",
                    "respawn_min = 1.0\nrespawn_substitute = 6.0\nmin_span = 0.5\nwhole_metres = true\n",
                ),
                ("zones/synthetic.cszsrv", spawns.as_str()),
                ("tables/npc_templates.toml", NPCS),
                (
                    "tables/npc_combat.toml",
                    "[[row]]\nid = 1\nmp_max = 15\n[[row]]\nid = 2\n[[row]]\nid = 3\n[[row]]\nid = 4\n[[row]]\nid = 5\n",
                ),
                (
                    "profile/rules/death.luau",
                    r#"return {
                    hit_chance = function() return "normal" end,
                    damage = function() return {hp = 200, mp = 200, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
                }"#,
                ),
            ]),
            extra_assets: BTreeMap::from([(
                "zones/death.cswalk",
                (AssetKind::Zone, AssetRole::Server, grid.to_bytes().unwrap()),
            )]),
            ..Default::default()
        });
        let (fixture, chars) = Fixture::start(&release, &[("Slayer", 1), ("Latecomer", 1)]).await;
        let (mut slayer, player, initial) = fixture.login("Slayer", chars[0]).await;
        let npcs: BTreeMap<_, _> = initial.into_iter().map(|npc| (npc.template, npc)).collect();
        let random = &npcs[&1];
        let first = &npcs[&2];
        let once = npcs[&3].id;
        let never = npcs[&4].id;
        let blocked = &npcs[&5];
        assert_eq!([blocked.position[0], blocked.position[2]], [12.3, 14.2]);
        let displaced = [12.5, blocked.position[1], 14.5];
        fixture.apply(1, Command::MoveNpc(blocked.id, displaced)).await;
        fixture
            .apply(1, Command::MoveNpc(first.id, [5.5, 0.0, 7.5]))
            .await;
        let Some(Reply::Spawned(copy)) = fixture
            .command(
                1,
                Command::SpawnCopy {
                    template: 1,
                    at: player.position,
                },
            )
            .await
        else {
            unreachable!()
        };

        fixture
            .apply(
                1,
                Command::Strike {
                    attacker: player.entity,
                    target: random.id,
                },
            )
            .await;
        assert_eq!(death(&mut slayer, random.id).await.killer, Some(player.entity));
        for id in [first.id, once, never, blocked.id, copy] {
            fixture.apply(1, Command::Kill(id)).await;
            assert_eq!(death(&mut slayer, id).await.killer, None);
        }
        let (mut late, _, nearby) = fixture.login("Latecomer", chars[1]).await;
        assert_eq!(nearby.len(), if seconds == 0.0 { 1 } else { 7 });
        assert_eq!(
            nearby.iter().filter(|npc| npc.state & DEAD != 0).count(),
            if seconds == 0.0 { 0 } else { 6 }
        );

        let lifecycle = |message: &ServerMessage| {
            matches!(
                message,
                ServerMessage::EntitySpawn(_) | ServerMessage::EntityDespawn(_)
            )
        };
        fixture.advance(1, 5 * HZ - 1).await;
        without(&mut late, lifecycle).await;
        fixture.advance(1, 1).await;
        if seconds == 5.0 {
            let mut removed = BTreeSet::new();
            for _ in 0..6 {
                let gone = late.entity_despawn().await.unwrap();
                assert_eq!(gone.reason, EntityDespawnReason::Died);
                removed.insert(gone.id);
            }
            assert_eq!(
                removed,
                BTreeSet::from([random.id, first.id, once, never, blocked.id, copy])
            );
        }
        assert!(fixture.command(1, Command::Inspect(never)).await.is_none());
        assert!(fixture.command(1, Command::Inspect(copy)).await.is_none());
        assert!(matches!(
            fixture.command(1, Command::InspectBrain(once)).await,
            Some(Reply::Brain { state: "dead", .. })
        ));

        fixture.advance(1, HZ - 1).await;
        without(&mut late, lifecycle).await;
        fixture.advance(1, 1).await;
        let revived = npc_respawn(&mut late).await;
        assert_eq!((revived.id, revived.hp_pct, revived.state), (random.id, 100, 0));
        for spawn in [random, &revived] {
            assert!((6.0..=20.0).contains(&spawn.position[0]));
            assert_eq!(spawn.position[0].fract(), 0.0);
            assert_eq!(spawn.position[2], 4.3);
            assert!((0.0..std::f32::consts::TAU).contains(&spawn.heading));
        }
        assert_ne!(random.position, revived.position);
        assert_ne!(random.heading, revived.heading);
        let Some(Reply::Npc {
            hp,
            mp,
            damage,
            total_damage,
        }) = fixture.command(1, Command::Inspect(random.id)).await
        else {
            unreachable!()
        };
        assert_eq!((hp, mp, total_damage), (100, 15, 0));
        assert!(damage.is_empty());
        assert!(matches!(
            fixture.command(1, Command::InspectBrain(random.id)).await,
            Some(Reply::Brain {
                state: "standing",
                target: None,
                ..
            })
        ));

        fixture.advance(1, HZ).await;
        assert_eq!(npc_respawn(&mut late).await, *first);
        fixture.advance(1, HZ).await;
        let revived = npc_respawn(&mut late).await;
        assert_eq!(
            (revived.id, revived.position, revived.heading),
            (blocked.id, displaced, 0.7)
        );
        fixture.advance(1, 8 * HZ).await;
        without(&mut late, lifecycle).await;
        fixture.server.shutdown().await.unwrap();
    }
}

const WITH_BIND: &str = "
[[bind]]
id = 1
nation = 2
position = [6.0, 0.0, 4.0]
heading = 0.8
radius = 0.0
[[bind]]
id = 2
nation = 1
position = [8.0, 0.0, 6.0]
heading = 0.2
radius = 0.25
[[bind]]
id = 3
nation = 1
position = [4.0, 0.0, 6.0]
heading = 0.3
radius = 0.25
[[bind]]
id = 4
nation = 1
position = [20.0, 0.0, 4.0]
heading = 0.4
radius = 0.0
";
const TABLE: &str = "
[[row]]
id = 1
zone = 1
nation = 1
to_zone = 4
area = [11.1, 8.0, 12.1, 8.0]
whole_metres = true
[[row]]
id = 2
zone = 2
nation = 0
area = [13.0, 9.0, 13.0, 9.0]
heading = 0.4
";

fn source_orders(prefix: &mut Vec<&'static str>, orders: &mut Vec<Vec<&'static str>>) {
    for source in ["table", "bind", "saved_bind", "start"] {
        if !prefix.contains(&source) {
            prefix.push(source);
            orders.push(prefix.clone());
            source_orders(prefix, orders);
            prefix.pop();
        }
    }
}

#[tokio::test]
async fn t_wld_15_all_distinct_respawn_source_orders() {
    let plain = START;
    let binds = format!("{START}{WITH_BIND}");
    let rows = format!(
        "{}{}",
        super::super::zone_rows(),
        r#"
[[row]]
id = 3
name = "zone.synthetic.name"
label = "zone.synthetic.label"
zone = "zones/synthetic.cszone"
environment = "environment/synthetic.csenv"
server = "zones/synthetic.cszsrv"
[[row]]
id = 4
name = "zone.synthetic_second.name"
label = "zone.synthetic_second.label"
zone = "zones/synthetic.cszone"
environment = "environment/synthetic.csenv"
server = "zones/synthetic-second.cszsrv"
"#
    );
    // Both sources, table only, bind only, and neither. A saved bind is absent in M6.
    let cases = [("Both", 1), ("Table", 2), ("Bind", 3), ("Neither", 4)];
    let mut orders = Vec::new();
    source_orders(&mut Vec::new(), &mut orders);
    assert_eq!(orders.len(), 64);
    for order in orders {
        let sources = format!("sources = {order:?}");
        let release = death_release(ReleaseOverrides {
            extra_files: BTreeMap::from([
                ("profile/respawn.toml", sources.as_str()),
                ("zones/synthetic.cszsrv", binds.as_str()),
                ("zones/synthetic-second.cszsrv", plain),
                ("tables/respawn_points.toml", TABLE),
            ]),
            zone_rows: Some(rows.clone()),
            ..Default::default()
        });
        let (fixture, chars) = Fixture::start(&release, &cases).await;
        for ((name, zone), id) in cases.into_iter().zip(chars) {
            let (mut bot, entry, _) = fixture.login(name, id).await;
            assert_eq!(entry.zone, zone);
            fixture.apply(zone, Command::Kill(entry.entity)).await;
            death(&mut bot, entry.entity).await;
            let source = order.iter().find(|&&source| match source {
                "table" => zone <= 2,
                "bind" => zone == 1 || zone == 3,
                "start" => true,
                _ => false,
            });
            let Some(&source) = source else {
                bot.respawn_request().unwrap();
                without(&mut bot, |msg| {
                    matches!(msg, ServerMessage::Respawn(_) | ServerMessage::ZoneChange(_))
                })
                .await;
                assert_eq!(fixture.player(zone, entry.entity).await.0, 0, "{order:?} {zone}");
                continue;
            };
            let destination = if source == "table" && zone == 1 { 4 } else { zone };
            let (point, _) = request_respawn(&mut bot, zone, destination).await;
            let [x, y, z] = point.position;
            match (source, zone) {
                ("table", 1) => assert_eq!((x, y, z, point.heading), (12.0, 0.0, 8.0, 0.75)),
                ("table", 2) => assert_eq!((x, y, z, point.heading), (13.0, 0.0, 9.0, 0.4)),
                ("bind", _) => {
                    assert!((x - 8.0).hypot(z - 6.0) <= 0.25);
                    assert_eq!(point.heading, 0.2);
                }
                _ => assert_eq!((x, y, z, point.heading), (4.0, 0.0, 4.0, 0.1)),
            }
            assert_eq!((point.hp, point.mp), (120, 60));
        }
        fixture.server.shutdown().await.unwrap();
    }
}

const ONE_NPC: &str = "
[[spawn]]
template = 1
position = [5.0, 0.0, 4.0]
heading = 0.0
";
const PROTECTION_RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 10, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    respawn_vitals = function(character)
        assert(character.zone == 1 and character.hp == 0 and character.hp_max == 120)
        return {hp = 27, mp = 7, protect_seconds = 0.5}
    end,
    regen = function(entity, context)
        local amounts = { standing = 1, moving = 2, sitting = 3 }
        assert(context.posture == entity.posture)
        return {hp = amounts[context.posture] + (if context.in_combat then 10 else 0), mp = 0}
    end,
}
"#;

async fn command_barrier(bot: &mut Bot, npc: EntityId) {
    bot.target_hp(npc).unwrap();
    receive(bot, |message| match message {
        ServerMessage::TargetHp(result) if result.id == npc => Some(()),
        _ => None,
    })
    .await;
}

#[tokio::test]
async fn t_wld_15_protection_and_regen_context() {
    let spawns = format!("{START}{ONE_NPC}");
    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/respawn.toml",
                "sources = ['start']\nprotect_time = 3.0\n",
            ),
            ("profile/regen.toml", "interval = 0.05\ncombat_window = 0.2\n"),
            ("profile/rules/death.luau", PROTECTION_RULES),
            ("tables/npc_templates.toml", "[[row]]\nid = 1\nnation = 2\n"),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid = 1\naggression = 'peaceful'\n",
            ),
            ("zones/synthetic.cszsrv", spawns.as_str()),
        ]),
        ..Default::default()
    });
    let (fixture, chars) = Fixture::start(&release, &[("Fighter", 1), ("Watcher", 1)]).await;
    let (mut bot, entry, nearby) = fixture.login("Fighter", chars[0]).await;
    let npc = nearby[0].id;
    let (mut observer, _, _) = fixture.login("Watcher", chars[1]).await;
    let id = entry.entity;
    bot.respawn_request().unwrap();
    without(&mut bot, |msg| matches!(msg, ServerMessage::Respawn(_))).await;

    // Death invalidates an active attack and discards the NPC's target.
    bot.attack_start(npc).unwrap();
    command_barrier(&mut bot, npc).await;
    fixture
        .apply(1, Command::SeedSearchTarget { npc, target: id })
        .await;
    fixture.apply(1, Command::Kill(id)).await;
    death(&mut bot, id).await;
    death(&mut observer, id).await;
    assert!(matches!(
        fixture.command(1, Command::Inspect(id)).await,
        Some(Reply::Player {
            selected: Some(target),
            attacking: false,
            ..
        }) if target == npc
    ));
    assert!(matches!(
        fixture.command(1, Command::InspectBrain(npc)).await,
        Some(Reply::Brain { target: None, .. })
    ));
    fixture.advance(1, 1).await;
    assert_eq!(fixture.player(1, id).await.0, 0);

    let (respawn, _) = request_respawn(&mut bot, 1, 1).await;
    assert_eq!((respawn.hp, respawn.mp), (27, 7));
    let gone = receive(&mut observer, |msg| match msg {
        ServerMessage::EntityDespawn(gone) if gone.id == id => Some(gone),
        ServerMessage::EntitySpawn(spawn) if spawn.id == id => unreachable!("spawn before corpse left"),
        _ => None,
    })
    .await;
    assert_eq!(gone.reason, EntityDespawnReason::Left);
    let spawn = observer.entity_spawn().await.unwrap();
    assert_eq!(spawn.id, id);
    assert_eq!(spawn.state & (DEAD | PROTECTED), PROTECTED);

    fixture
        .apply(
            1,
            Command::NpcStrike {
                attacker: npc,
                target: id,
                skill: None,
            },
        )
        .await;
    let blocked = receive(&mut bot, |msg| match msg {
        ServerMessage::AttackResult(attack) if attack.attacker == npc => Some(attack.damage),
        _ => None,
    })
    .await;
    assert_eq!(blocked, 0);
    bot.attack_start(npc).unwrap();
    command_barrier(&mut bot, npc).await;
    fixture.advance(1, HZ / 2 - 1).await;
    assert_eq!(fixture.player(1, id).await, (27, 7, PROTECTED));
    without(&mut bot, |msg| matches!(msg, ServerMessage::AttackResult(_))).await;
    fixture.advance(1, 1).await;
    assert_eq!(fixture.player(1, id).await, (38, 7, 0));
    assert_eq!(
        receive(&mut bot, |msg| match msg {
            ServerMessage::AttackResult(attack) => Some(attack.attacker),
            _ => None,
        })
        .await,
        id
    );
    bot.attack_stop().unwrap();
    command_barrier(&mut bot, npc).await;
    fixture
        .apply(
            1,
            Command::NpcStrike {
                attacker: npc,
                target: id,
                skill: None,
            },
        )
        .await;
    assert_eq!(fixture.player(1, id).await.0, 28);

    // Change only posture and the expiry of the combat window between regen ticks.
    let at = respawn.position;
    bot.move_input(input(at, 1, MoveMode::Run, None)).unwrap();
    command_barrier(&mut bot, npc).await;
    fixture.advance(1, 1).await;
    assert_eq!(fixture.player(1, id).await.0, 40); // moving, in combat
    bot.move_input(input(at, 2, MoveMode::Stop, None)).unwrap();
    command_barrier(&mut bot, npc).await;
    fixture.advance(1, 1).await;
    assert_eq!(fixture.player(1, id).await.0, 51); // standing, in combat
    bot.send(ClientMessage::Posture(Posture { sitting: true }))
        .unwrap();
    command_barrier(&mut bot, npc).await;
    fixture.advance(1, 1).await;
    assert_eq!(fixture.player(1, id).await.0, 64); // sitting, in combat
    fixture.advance(1, 1).await;
    assert_eq!(fixture.player(1, id).await.0, 67); // sitting, out of combat
    bot.move_input(input(at, 3, MoveMode::Run, None)).unwrap();
    command_barrier(&mut bot, npc).await;
    fixture.advance(1, 1).await;
    assert_eq!(fixture.player(1, id).await.0, 69); // moving, out of combat
    bot.move_input(input(at, 4, MoveMode::Stop, None)).unwrap();
    command_barrier(&mut bot, npc).await;
    fixture.advance(1, 1).await;
    assert_eq!(fixture.player(1, id).await.0, 70); // standing, out of combat

    fixture.server.shutdown().await.unwrap();
}

const ARRIVAL_RULES: &str = r#"
return {
    respawn_vitals = function(character)
        if character.zone == 2 then
            return {hp = 1, mp = 1, protect_seconds = 1.0}
        end
        return {hp = 1, mp = 1}
    end,
}
"#;

async fn spawn_of(bot: &mut Bot, id: EntityId) -> EntitySpawn {
    receive(bot, |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.id == id => Some(spawn),
        _ => None,
    })
    .await
}

async fn despawn_of(bot: &mut Bot, id: EntityId) -> EntityDespawnReason {
    receive(bot, |message| match message {
        ServerMessage::EntityDespawn(gone) if gone.id == id => Some(gone.reason),
        ServerMessage::EntitySpawn(spawn) if spawn.id == id => unreachable!("spawn before despawn"),
        _ => None,
    })
    .await
}

async fn gm_ok(bot: &mut Bot, line: &str) {
    bot.gm_command(line).unwrap();
    receive(bot, |message| match message {
        ServerMessage::GmResult(result) => {
            assert!(result.ok, "{line}: {result:?}");
            Some(())
        }
        _ => None,
    })
    .await;
}

/// T-WLD-15 (Q-1468): with `respawn.protect_on` holding `enter` and `zone_change`, entering the world and
/// changing zone protect for `respawn_vitals`' time (else `respawn.protect_time`) without applying its hp and mp,
/// a warp within the zone does not, and a respawn does not when the list lacks `respawn`.
#[tokio::test]
async fn t_wld_15_q1468_enter_and_zone_change_protect_but_a_warp_and_unlisted_respawn_do_not() {
    let spawns = format!("{START}{ONE_NPC}");
    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/respawn.toml",
                "sources = ['start']\nprotect_time = 0.5\nprotect_on = ['enter', 'zone_change']\n",
            ),
            ("profile/rules/death.luau", ARRIVAL_RULES),
            ("tables/npc_templates.toml", "[[row]]\nid = 1\nnation = 2\n"),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid = 1\naggression = 'peaceful'\n",
            ),
            ("zones/synthetic.cszsrv", spawns.as_str()),
            ("zones/synthetic-second.cszsrv", START),
        ]),
        ..Default::default()
    });
    let (fixture, chars) = Fixture::start(&release, &[("Watcher", 1), ("Arriver", 1)]).await;
    {
        let db = SqliteStorage::open_default(&fixture.database).unwrap();
        let account = db.load_character(chars[1]).unwrap().unwrap().account_id.unwrap();
        db.set_gm_level(account, cs_storage::GmLevel::GameMaster).unwrap();
    }
    let (mut watcher, _, _) = fixture.login("Watcher", chars[0]).await;
    let (mut bot, entry, _) = fixture.login("Arriver", chars[1]).await;
    let id = entry.entity;
    let seen = receive(&mut watcher, |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.id == id => Some(spawn),
        _ => None,
    })
    .await;
    assert_eq!(seen.state & PROTECTED, PROTECTED, "MSG-010 bit 4 on entering");
    // `protect_time` applies in zone 1; `respawn_vitals`' hp and mp do not.
    let (hp, mp, state) = fixture.player(1, id).await;
    assert_eq!((hp, mp, state & PROTECTED), (100, 50, PROTECTED));
    fixture.advance(1, HZ / 2 - 1).await;
    assert_eq!(fixture.player(1, id).await.2 & PROTECTED, PROTECTED);
    fixture.advance(1, 1).await;
    assert_eq!(fixture.player(1, id).await.2 & PROTECTED, 0);

    gm_ok(&mut bot, "goto 1 6 5").await;
    assert_eq!(
        fixture.player(1, id).await.2 & PROTECTED,
        0,
        "a warp within the zone"
    );

    bot.gm_command("zone 2").unwrap();
    receive(&mut bot, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    bot.zone_ready(2).await.unwrap();
    let (hp, _, state) = fixture.player(2, id).await;
    assert_eq!((hp, state & PROTECTED), (100, PROTECTED));
    fixture.advance(2, HZ - 1).await;
    assert_eq!(fixture.player(2, id).await.2 & PROTECTED, PROTECTED);
    fixture.advance(2, 1).await;
    assert_eq!(fixture.player(2, id).await.2 & PROTECTED, 0);

    fixture.apply(2, Command::Kill(id)).await;
    death(&mut bot, id).await;
    request_respawn(&mut bot, 2, 2).await;
    assert_eq!(
        fixture.player(2, id).await.2 & PROTECTED,
        0,
        "respawn is not listed"
    );
    fixture.server.shutdown().await.unwrap();
}

/// T-WLD-15 (Q-1474): a character saved dead enters dead, gets `Death` (killer none) without a new experience loss,
/// keeps its pending loss and gets no arrival protection; observers see the dead spawn and the death.
#[tokio::test]
async fn t_wld_15_q1474_character_saved_dead_enters_dead_and_keeps_its_pending_loss() {
    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/respawn.toml",
                "sources = ['start']\nprotect_time = 2.0\nprotect_on = ['respawn', 'enter', 'zone_change']\n",
            ),
            (
                "profile/rules/death.luau",
                "return { death_penalty = function() return 10 end }",
            ),
        ]),
        ..Default::default()
    });
    let (fixture, chars) = Fixture::start(&release, &[("Watcher", 1), ("Fallen", 1)]).await;
    {
        let db = SqliteStorage::open_default(&fixture.database).unwrap();
        let mut state = db.load_character(chars[1]).unwrap().unwrap().state;
        state.hp = 0;
        state.last_death_loss = 7;
        state.last_killer_player = true;
        db.save_character_state(chars[1], &state).unwrap();
    }
    let (mut watcher, _, _) = fixture.login("Watcher", chars[0]).await;
    let (mut bot, entry, _) = fixture.login("Fallen", chars[1]).await;
    let id = entry.entity;
    assert_eq!(death(&mut bot, id).await.killer, None);
    let seen = receive(&mut watcher, |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.id == id => Some(spawn),
        ServerMessage::Death(death) if death.id == id => unreachable!("Death before the spawn"),
        _ => None,
    })
    .await;
    assert_eq!(seen.state & (DEAD | PROTECTED), DEAD);
    assert_eq!(death(&mut watcher, id).await.killer, None);
    let (hp, _, state) = fixture.player(1, id).await;
    assert_eq!((hp, state & (DEAD | PROTECTED)), (0, DEAD));
    fixture.advance(1, 2).await;
    assert!(matches!(
        bot.logout().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_)
    ));
    let db = SqliteStorage::open_default(&fixture.database).unwrap();
    let saved = db.load_character(chars[1]).unwrap().unwrap().state;
    assert_eq!(
        (
            saved.hp,
            saved.experience,
            saved.last_death_loss,
            saved.last_killer_player
        ),
        (0, 25, 7, true)
    );

    // It leaves the state by a respawn, which clears the pending loss.
    let (mut bot, entry, _) = fixture.login("Fallen", chars[1]).await;
    death(&mut bot, entry.entity).await;
    let (respawn, _) = request_respawn(&mut bot, 1, 1).await;
    assert_eq!(respawn.hp, 120);
    assert_eq!(
        fixture.player(1, entry.entity).await.2 & (DEAD | PROTECTED),
        PROTECTED
    );
    fixture.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn q_1473_arrival_marks_only_respawn_entry_and_zone_change_spawns() {
    use cs_bot::proto::ArrivalKind;

    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            ("profile/interest.toml", "region_size = 8.0\nradius = 1\n"),
            ("profile/respawn.toml", "sources = ['table', 'start']\n"),
            (
                "profile/rules/death.luau",
                "return { death_penalty = function() return 5 end }",
            ),
            (
                "tables/respawn_points.toml",
                "[[row]]\nid=1\nzone=1\nnation=1\nto_zone=2\narea=[6,4,6,4]",
            ),
            ("zones/synthetic-second.cszsrv", START),
        ]),
        ..Default::default()
    });
    let (temp, _, mut config, tls) = fixture(&release);
    config.worlds[0].tick_rate_hz = HZ as u16;
    config.worlds[0].simulation_seed = Some(19);
    config.manual_zone_ticks_for_test = true;
    config.login.password_hash.memory_kib = 1024;
    let players = [("Arriver", 1), ("Watcher", 1), ("Remote", 2)];
    seed(&config, &players.map(|(name, _)| name));
    let database = config.storage.path.clone();
    let db = SqliteStorage::open_default(&database).unwrap();
    let chars = players.map(|(name, zone)| setup(&db, name, name, zone, [6.0, 0.1875, 4.0]));
    let arriver = db.load_character(chars[0]).unwrap().unwrap();
    db.set_gm_level(arriver.account_id.unwrap(), cs_storage::GmLevel::GameMaster)
        .unwrap();
    drop(db);
    let fixture = Fixture {
        server: Server::start(config).await.unwrap(),
        database,
        tls,
        _temp: temp,
    };
    let (mut watcher, watcher_entry, _) = fixture.login("Watcher", chars[1]).await;
    let (mut remote, _, _) = fixture.login("Remote", chars[2]).await;

    // EnterWorld: the players around get `enter`; the spawns the newcomer receives carry none.
    let (mut bot, entry, near) = fixture.login("Arriver", chars[0]).await;
    let id = entry.entity;
    let watched = near
        .iter()
        .find(|spawn| spawn.id == watcher_entry.entity)
        .unwrap();
    assert_eq!(watched.arrival, None);
    assert_eq!(spawn_of(&mut watcher, id).await.arrival, Some(ArrivalKind::Enter));

    // A warp out of range and back is not an arrival.
    gm_ok(&mut bot, "goto 1 30 4").await;
    assert_eq!(
        despawn_of(&mut watcher, id).await,
        EntityDespawnReason::OutOfRange
    );
    gm_ok(&mut bot, "goto 1 6 4").await;
    let warped = spawn_of(&mut watcher, id).await;
    assert_eq!((warped.position[0], warped.arrival), (6.0, None));

    // A respawn through a zone change spawns as `respawn` in the new zone.
    fixture.advance(1, 3).await;
    fixture.apply(1, Command::Kill(id)).await;
    death(&mut bot, id).await;
    death(&mut watcher, id).await;
    request_respawn(&mut bot, 1, 2).await;
    assert_eq!(despawn_of(&mut watcher, id).await, EntityDespawnReason::Left);
    let respawned = spawn_of(&mut remote, id).await;
    assert_eq!(respawned.state & DEAD, 0);
    assert_eq!(respawned.arrival, Some(ArrivalKind::Respawn));

    // A respawn in the same zone: the corpse leaves, then the player comes back as `respawn`.
    fixture.apply(2, Command::Kill(id)).await;
    death(&mut bot, id).await;
    death(&mut remote, id).await;
    request_respawn(&mut bot, 2, 2).await;
    assert_eq!(despawn_of(&mut remote, id).await, EntityDespawnReason::Left);
    assert_eq!(
        spawn_of(&mut remote, id).await.arrival,
        Some(ArrivalKind::Respawn)
    );

    // A zone change that is not a respawn spawns as `enter`.
    bot.gm_command("goto 1 6 4").unwrap();
    let (mut zone, mut done) = (None, false);
    while zone.is_none() || !done {
        match timeout(WAIT, bot.recv()).await.unwrap().unwrap() {
            ServerMessage::ZoneChange(change) => zone = Some(change.zone),
            ServerMessage::GmResult(result) => done = result.ok,
            _ => {}
        }
    }
    assert_eq!(zone, Some(1));
    bot.zone_ready(1).await.unwrap();
    assert_eq!(despawn_of(&mut remote, id).await, EntityDespawnReason::Zone);
    assert_eq!(spawn_of(&mut watcher, id).await.arrival, Some(ArrivalKind::Enter));
    fixture.server.shutdown().await.unwrap();
}

const DEATH_RULES: &str = r#"
return {
    derive_stats = function(c)
        local hp = if c.name == "Floor" and c.hp == 70 then 10 else 100 + c.level * 10 + c.zone
        return {hp_max = hp, mp_max = 60 + c.zone, attack_interval = 1.5, attack_reach = 2, values = {}}
    end,
    hit_chance = function() return "normal" end,
    damage = function(_, target)
        return {hp = if target.name == "Floor" then 30 else 200, mp = 12, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    death_penalty = function(victim, killer, cause)
        assert(victim.kind == "player" and victim.hp == 0)
        if victim.zone == 1 and cause == "strike" then
            assert(victim.level == 3 and killer.template.id == 1 and killer.zone == 1)
            return 30
        elseif victim.zone == 2 and cause == "skill" then
            assert(victim.level == 2 and killer.template.id == 1 and killer.zone == 2)
            return 100
        end
        assert(cause == "other" and killer == nil)
        return if victim.name == "Fallback" then -1 else 25
    end,
    respawn_redirect = function(character)
        assert(character.kind == "player" and character.hp == 0)
        if character.name == "Fallback" then return 65536 end
        if character.name == "Redirect" then
            assert(character.zone == 2)
            return 1
        end
        if character.zone == 1 then return 2 end
        return character.zone
    end,
    respawn_vitals = function(character)
        if character.name == "Fallback" then
            return {hp = 31, mp = 17, protect_seconds = 61}
        end
        if character.name == "Redirect" then
            assert(character.zone == 1 and character.position[1] == 4)
            return {hp = 26, mp = 19, protect_seconds = 0}
        end
        assert(character.zone == 2 and character.level == 2 and character.hp_max == 122)
        assert(character.position[1] == 13 and character.hp == 0)
        return {hp = 44, mp = 33}
    end,
}
"#;

#[tokio::test]
async fn t_wld_16_death_and_respawn_rule_inputs_and_fallbacks() {
    let first = format!("{START}{ONE_NPC}");
    let second = format!("{START}{ONE_NPC}");
    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/respawn.toml",
                "sources = ['table', 'start']\nprotect_time = 0.1\n",
            ),
            (
                "profile/level.toml",
                "can_lose = true\nlose_min = 3\nexperience_mode = 'per_level'\n",
            ),
            ("profile/stats.toml", "hp_floor = 20\n"),
            ("profile/rules/death.luau", DEATH_RULES),
            ("tables/npc_templates.toml", "[[row]]\nid = 1\nnation = 2\n"),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid = 1\naggression = 'peaceful'\n",
            ),
            (
                "tables/levels.toml",
                "[[row]]\nlevel = 1\nexperience = 50\n[[row]]\nlevel = 2\nexperience = 100\n",
            ),
            (
                "tables/respawn_points.toml",
                "[[row]]\nid = 1\nzone = 2\nnation = 0\narea = [13.0, 9.0, 13.0, 9.0]\n",
            ),
            ("zones/synthetic.cszsrv", first.as_str()),
            ("zones/synthetic-second.cszsrv", second.as_str()),
        ]),
        ..Default::default()
    });
    let (fixture, chars) = Fixture::start(
        &release,
        &[("Victim", 1), ("Floor", 1), ("Fallback", 1), ("Redirect", 2)],
    )
    .await;
    let (mut bot, entry, nearby) = fixture.login("Victim", chars[0]).await;
    let npc = nearby[0].id;
    fixture
        .apply(
            1,
            Command::NpcStrike {
                attacker: npc,
                target: entry.entity,
                skill: None,
            },
        )
        .await;
    assert_eq!(death(&mut bot, entry.entity).await.killer, Some(npc));
    let level: LevelChange = receive(&mut bot, |message| match message {
        ServerMessage::LevelChange(value) => Some(value),
        ServerMessage::SelfStats(_) => unreachable!("SelfStats before LevelChange"),
        _ => None,
    })
    .await;
    assert_eq!(level.level, 2);
    assert_eq!(level.own.unwrap().experience, 95);
    let stats = self_stats(&mut bot).await;
    assert_eq!(
        (stats.hp, stats.mp, stats.hp_max, stats.experience),
        (0, 38, 121, 95)
    );
    let (respawn, entities) = request_respawn(&mut bot, 1, 2).await;
    assert_eq!(
        (respawn.hp, respawn.mp, respawn.position[0], respawn.heading),
        (44, 33, 13.0, 0.75)
    );
    assert_eq!(fixture.player(2, entry.entity).await.2 & PROTECTED, PROTECTED);
    fixture.advance(2, 2).await;
    assert_eq!(fixture.player(2, entry.entity).await.2 & PROTECTED, 0);

    let (mut watcher, floor_entry, _) = fixture.login("Floor", chars[1]).await;
    fixture
        .apply(
            1,
            Command::NpcStrike {
                attacker: npc,
                target: floor_entry.entity,
                skill: None,
            },
        )
        .await;
    let floor = self_stats(&mut watcher).await;
    assert_eq!((floor.hp, floor.hp_max), (20, 10));
    let floor_percent = receive(&mut watcher, |message| match message {
        ServerMessage::AttackResult(hit) if hit.target == floor_entry.entity => Some(hit.target_hp_pct),
        _ => None,
    })
    .await;
    assert_eq!(floor_percent, 100);
    fixture.apply(1, Command::Kill(floor_entry.entity)).await;
    death(&mut watcher, floor_entry.entity).await;
    assert_eq!(self_stats(&mut watcher).await.experience, 0);

    let (mut fallback, fallback_entry, _) = fixture.login("Fallback", chars[2]).await;
    fixture.apply(1, Command::Kill(fallback_entry.entity)).await;
    death(&mut fallback, fallback_entry.entity).await;
    assert_eq!(self_stats(&mut fallback).await.experience, 25);
    let (fallback_respawn, _) = request_respawn(&mut fallback, 1, 1).await;
    assert_eq!((fallback_respawn.hp, fallback_respawn.mp), (131, 61));
    assert_eq!(
        fixture.player(1, fallback_entry.entity).await.2 & PROTECTED,
        PROTECTED
    );

    let (mut redirected, redirect_entry, _) = fixture.login("Redirect", chars[3]).await;
    fixture.apply(2, Command::Kill(redirect_entry.entity)).await;
    death(&mut redirected, redirect_entry.entity).await;
    let (start, _) = request_respawn(&mut redirected, 2, 1).await;
    assert_eq!(
        (start.position, start.heading, start.hp, start.mp),
        ([4.0, 0.0, 4.0], 0.1, 26, 19)
    );
    assert_eq!(fixture.player(1, redirect_entry.entity).await.2 & PROTECTED, 0);

    let destination_npc = entities[0].id;
    fixture
        .apply(
            2,
            Command::NpcStrike {
                attacker: destination_npc,
                target: entry.entity,
                skill: Some(7),
            },
        )
        .await;
    assert_eq!(death(&mut bot, entry.entity).await.killer, Some(destination_npc));
    assert_eq!(self_stats(&mut bot).await.experience, 0);
    let (restored, _) = request_respawn(&mut bot, 2, 2).await;
    assert_eq!((restored.hp, restored.mp), (44, 33));
    assert_eq!(self_stats(&mut bot).await.hp, 44);
    receive(&mut bot, |message| match message {
        ServerMessage::EntityState(state) if state.id == entry.entity => Some(()),
        _ => None,
    })
    .await;
    assert!(matches!(
        bot.logout().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_)
    ));
    fixture.server.shutdown().await.unwrap();
    let db = SqliteStorage::open_default(&fixture.database).unwrap();
    let saved = db.load_character(chars[0]).unwrap().unwrap().state;
    assert_eq!(
        (saved.zone, saved.position, saved.heading),
        (2, restored.position, restored.heading)
    );
    assert_eq!(
        (saved.hp, saved.mp, saved.level, saved.experience),
        (44, 33, 2, 0)
    );
}

async fn self_stats(bot: &mut Bot) -> SelfStats {
    receive(bot, |message| match message {
        ServerMessage::SelfStats(stats) => Some(stats),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn t_sks_11_zone_transfer_and_logout_save_skill_state() {
    use cs_bot::proto::{ClientMessage, Logout};
    use cs_storage::{Cooldown, CooldownKey, StatusInstance, StatusTime};

    let release = death_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            ("tables/classes.csv", "id,name\n1,class.one\n"),
            ("profile/respawn.toml", "sources = ['table', 'start']\n"),
            (
                "profile/rules/death.luau",
                "return { death_penalty = function() return 5 end }",
            ),
            (
                "tables/respawn_points.toml",
                "[[row]]\nid=1\nzone=1\nnation=1\nto_zone=2\narea=[6,4,6,4]",
            ),
            (
                "tables/skill_pages.toml",
                "[[row]]\nid=1\nkey='test'\nclasses=[1]",
            ),
            (
                "tables/statuses.toml",
                "
[[row]]
id=1
key='survives'
persist='online'
ends_on=[]
[[row]]
id=2
key='on_death'
persist='online'
ends_on=['death']
[[row]]
id=3
key='on_zone'
persist='online'
ends_on=['zone_change']
[[row]]
id=4
key='stale'
persist='real'
ends_on=[]
",
            ),
        ]),
        ..Default::default()
    });
    let (fixture, ids) = Fixture::start(&release, &[("Skilled", 1)]).await;
    let id = ids[0];
    let db = SqliteStorage::open_default(&fixture.database).unwrap();
    let mut state = db.load_character(id).unwrap().unwrap().state;
    state.skill_points = [(1, 3)].into();
    state.skill_timers.statuses = (1..=4)
        .map(|status| StatusInstance {
            status,
            skill: None,
            item: None,
            beneficial: true,
            time: if status == 4 {
                StatusTime::EndUtc(1)
            } else {
                StatusTime::RemainingMillis(80 * 1_000 / HZ)
            },
            mods: vec![status as u8],
            form: None,
            source_name: None,
            extended: false,
        })
        .collect();
    state.skill_timers.cooldowns = vec![Cooldown {
        key: CooldownKey::Group(7),
        end_utc: i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap()
            + 60_000,
    }];
    db.save_character_state(id, &state).unwrap();

    let (mut bot, entry, _) = fixture.login("Skilled", id).await;
    fixture.advance(1, 3).await;
    fixture.apply(1, Command::Kill(entry.entity)).await;
    death(&mut bot, entry.entity).await;
    request_respawn(&mut bot, 1, 2).await;
    let saved = db.load_character(id).unwrap().unwrap().state;
    assert_eq!(saved.zone, 2);
    assert_eq!(saved.skill_points, [(1, 3)].into());
    assert_eq!(saved.last_death_loss, 0);
    assert!(!saved.last_killer_player);
    assert_eq!(saved.skill_timers.statuses.len(), 1);
    assert_eq!(saved.skill_timers.statuses[0].status, 1);
    assert_eq!(
        saved.skill_timers.statuses[0].time,
        StatusTime::RemainingMillis(77 * 1_000 / HZ)
    );
    assert_eq!(saved.skill_timers.cooldowns[0].key, CooldownKey::Group(7));

    fixture.advance(2, 7).await;
    bot.send(ClientMessage::Logout(Logout {})).unwrap();
    assert!(matches!(
        timeout(WAIT, bot.leave_answer()).await.unwrap().unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_),
    ));
    let saved = db.load_character(id).unwrap().unwrap().state;
    assert_eq!(
        saved.skill_timers.statuses[0].time,
        StatusTime::RemainingMillis(70 * 1_000 / HZ)
    );

    let (mut bot, entry, _) = fixture.login("Skilled", id).await;
    assert_eq!(entry.zone, 2);
    fixture.advance(2, 1).await;
    bot.send(ClientMessage::Logout(Logout {})).unwrap();
    assert!(matches!(
        timeout(WAIT, bot.leave_answer()).await.unwrap().unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_),
    ));
    let saved = db.load_character(id).unwrap().unwrap().state;
    assert_eq!(
        saved.skill_timers.statuses[0].time,
        StatusTime::RemainingMillis(69 * 1_000 / HZ)
    );
    assert_eq!(saved.skill_timers.statuses[0].mods, [1]);
    assert_eq!(saved.skill_timers.cooldowns[0].key, CooldownKey::Group(7));
    fixture.server.shutdown().await.unwrap();
}
