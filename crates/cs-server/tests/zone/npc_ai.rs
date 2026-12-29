#![allow(
    clippy::panic,
    reason = "show unexpected actor replies in headless assertions"
)]

use std::fmt::Write;

use cs_bot::proto::{EntityId, EntityMove};
use cs_formats::walk::{Flags, WalkGrid};
use cs_pack_core::{AssetKind, Role as AssetRole};
use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply};

use crate::network_support::is_server_clock;

use super::*;

const PROFILE: &str = "
name = 'synthetic'
version = '1.0.0'
profile_api = '3.0'
[parts]
values = ['looks', 'interest', 'npc', 'wander', 'leash', 'regen', 'combat']
";

#[path = "npc_fight.rs"]
mod npc_fight;
#[path = "skills_npc.rs"]
mod skills_npc;
const RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function(attacker, target)
        return {hp = 1, mp = 1, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    retarget = function(npc, target, striker, rng)
        assert(npc.template.id > 0 and target.id ~= striker.id and rng:real() < 1)
        return if npc.hp % 2 == 0 then "keep" else "switch"
    end,
    warp_allowed = function(character, warp)
        assert(character.kind == "player" and character.zone == 1 and warp.to_position ~= nil)
        return {kind = if warp.id == 1 then "other" else "ok"}
    end,
}
"#;

struct Fixture<'a> {
    npcs: &'a str,
    wander: &'a str,
    leash: &'a str,
    templates: &'a str,
    combat: &'a str,
    combat_settings: &'a str,
    spawns: &'a str,
    grid: Option<WalkGrid>,
    gradient: f32,
    interest: &'a str,
    rules: &'a str,
    extra_files: BTreeMap<&'static str, &'a str>,
}

impl Default for Fixture<'_> {
    fn default() -> Self {
        Self {
            npcs: "",
            wander: "player_radius = 0.0\n",
            leash: "",
            templates: "[[row]]\nid = 1\nnation = 2\n",
            combat: "[[row]]\nid = 1\n",
            combat_settings: "protect_own_nation = false\n",
            spawns: "",
            grid: None,
            gradient: 0.0,
            interest: "region_size = 16.0\nradius = 1\n",
            rules: RULES,
            extra_files: BTreeMap::new(),
        }
    }
}

impl Fixture<'_> {
    fn release(&self) -> BuiltRelease {
        use cs_formats::terrain::{self, Cell, Header, LayerBlend, NO_TILE, Terrain};
        let mut server = String::from("format = 1\nstart = { position = [4.0, 0.0, 4.0], heading = 0.0 }\n");
        let mut extra_assets = BTreeMap::new();
        if let Some(grid) = &self.grid {
            server.push_str("walk_grid = 'zones/ai.cswalk'\n");
            extra_assets.insert(
                "zones/ai.cswalk",
                (AssetKind::Zone, AssetRole::Server, grid.to_bytes().unwrap()),
            );
        }
        server.push_str(self.spawns);
        let mut replace_assets = BTreeMap::new();
        if self.gradient != 0.0 {
            let terrain = Terrain {
                header: Header {
                    samples_per_side: 33,
                    cell_size: 4.0,
                    origin: [-32.0, 0.0],
                    layer_blend: LayerBlend::Add,
                    colour_map_double_inset: false,
                },
                heights: (0..33 * 33)
                    .map(|sample| (sample % 33) as f32 * 4.0 * self.gradient)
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
            replace_assets.insert("terrain/synthetic.csterrain", terrain::write(&terrain).unwrap());
        }
        let mut extra_files = BTreeMap::from([
            ("profile/profile.toml", PROFILE),
            ("profile/interest.toml", self.interest),
            ("profile/npc.toml", self.npcs),
            ("profile/wander.toml", self.wander),
            ("profile/leash.toml", self.leash),
            ("profile/regen.toml", "interval = 600.0\n"),
            ("profile/combat.toml", self.combat_settings),
            ("profile/rules/ai.luau", self.rules),
            ("tables/npc_templates.toml", self.templates),
            ("tables/npc_combat.toml", self.combat),
            ("zones/synthetic.cszsrv", server.as_str()),
        ]);
        extra_files.extend(&self.extra_files);
        build_synthetic_release(ReleaseOverrides {
            extra_files,
            extra_assets,
            replace_assets,
            ..Default::default()
        })
    }
}

#[derive(Clone, Copy)]
struct Player<'a> {
    name: &'a str,
    pos: [f32; 3],
    gm: bool,
    dead: bool,
}

fn player(name: &str, x: f32, z: f32) -> Player<'_> {
    Player {
        name,
        pos: [x, 0.0, z],
        gm: false,
        dead: false,
    }
}

struct Arena {
    server: Server,
    _work: TempDir,
    bots: Vec<(Bot, EntityId)>,
    characters: Vec<CharId>,
    npcs: BTreeMap<u32, EntityId>,
}

impl Arena {
    async fn start(f: Fixture<'_>, players: &[Player<'_>]) -> Self {
        let release = f.release();
        let (work, _, mut config, tls) = fixture(&release);
        config.manual_zone_ticks_for_test = true;
        config.worlds[0].simulation_seed = Some(9684);
        config.worlds[0].outbound_capacity = 8192;
        config.limits.rate_combat_burst = 256;
        seed(&config, &players.iter().map(|p| p.name).collect::<Vec<_>>());
        let db = SqliteStorage::open_default(&config.storage.path).unwrap();
        let ids: Vec<_> = players
            .iter()
            .map(|p| {
                let id = setup(&db, p.name, p.name, 1, p.pos);
                let mut character = db.load_character(id).unwrap().unwrap();
                if p.dead {
                    character.state.hp = 0;
                    db.save_character_state(id, &character.state).unwrap();
                }
                if p.gm {
                    db.set_gm_level(character.account_id.unwrap(), cs_storage::GmLevel::GameMaster)
                        .unwrap();
                }
                id
            })
            .collect();
        drop(db);
        let server = Server::start(config).await.unwrap();
        let mut bots = Vec::new();
        let mut npcs = BTreeMap::new();
        for (id, p) in ids.iter().zip(players) {
            let mut bot = world(&server, tls.clone(), p.name).await;
            let enter = bot.select_character(id.0).await.unwrap();
            let entry = bot.zone_ready(1).await.unwrap();
            npcs.extend(entry.npcs().map(|npc| (npc.template, npc.id)));
            bots.push((bot, enter.entity));
        }
        Self {
            server,
            _work: work,
            bots,
            characters: ids,
            npcs,
        }
    }

    async fn command(&self, command: Command) -> Reply {
        self.server.test_combat(WORLD, 1, command).await.unwrap()
    }

    async fn advance(&self, count: u64) -> (Duration, Duration) {
        match self.command(Command::AdvanceTicks(count)).await {
            Reply::TickTimes { worst, mean } => (worst, mean),
            unexpected => panic!("{unexpected:?}"),
        }
    }

    async fn brain(&self, template: u32) -> Brain {
        match self.command(Command::InspectBrain(self.npcs[&template])).await {
            Reply::Brain {
                position,
                state,
                target,
                returning,
                last_action,
                delay,
            } => Brain {
                position,
                state,
                target,
                returning,
                last_action,
                delay,
            },
            unexpected => panic!("{unexpected:?}"),
        }
    }

    async fn damage(&self, template: u32) -> (u32, u32, u64, BTreeMap<CharId, u64>) {
        match self.command(Command::Inspect(self.npcs[&template])).await {
            Reply::Npc {
                hp,
                mp,
                total_damage,
                damage,
            } => (hp, mp, total_damage, damage),
            unexpected => panic!("{unexpected:?}"),
        }
    }

    async fn strike(&self, player: usize, template: u32) {
        self.command(Command::Strike {
            attacker: self.bots[player].1,
            target: self.npcs[&template],
        })
        .await;
    }

    async fn gm_command(&mut self, player: usize, line: &str) {
        let bot = &mut self.bots[player].0;
        bot.gm_command(line).unwrap();
        let result = timeout(WAIT, async {
            loop {
                if let ServerMessage::GmResult(result) = bot.recv().await.unwrap() {
                    break result;
                }
            }
        })
        .await
        .unwrap();
        assert!(result.ok, "{result:?}");
    }

    async fn stop(self) {
        drop(self.bots);
        self.server.shutdown().await.unwrap();
    }

    async fn messages(&mut self, player: usize) -> Vec<ServerMessage> {
        let (bot, id) = &mut self.bots[player];
        // The HP reply is a FIFO marker on this connection. A preceding MoveInput
        // has reached the inbox by this point and earlier broadcasts have been read.
        bot.target_hp(*id).unwrap();
        timeout(WAIT, async {
            let mut messages = Vec::new();
            loop {
                let msg = bot.recv().await.unwrap();
                if matches!(msg, ServerMessage::TargetHp(ref reply) if reply.id == *id) {
                    return messages;
                }
                messages.push(msg);
            }
        })
        .await
        .unwrap()
    }

    async fn moves(&mut self, player: usize, template: u32) -> Vec<EntityMove> {
        let id = self.npcs[&template];
        self.messages(player)
            .await
            .into_iter()
            .filter_map(|msg| match msg {
                ServerMessage::EntityMove(movement) if movement.id == id => Some(movement),
                _ => None,
            })
            .collect()
    }
}

#[derive(Debug)]
struct Brain {
    position: [f32; 3],
    state: &'static str,
    target: Option<EntityId>,
    returning: bool,
    last_action: u64,
    delay: u64,
}

const PATH: &str = "
[[spawn]]
template = 1
position = [4.0, 0.0, 4.0]
heading = 0.0
move = 'path_loop'
path = [[13.0, 4.0], [4.0, 4.0]]
";

#[tokio::test]
async fn t_wld_12_strikes_use_the_shown_point_of_a_walking_npc() {
    let mut arena = Arena::start(
        Fixture {
            spawns: PATH,
            templates: "[[row]]\nid = 1\nnation = 2\nwalk_speed = 1.0\nbody_radius = 0.5\n",
            combat: "[[row]]\nid = 1\nidle_time = 0.1\n",
            combat_settings: "radius_share = 0.0\n",
            rules: r#"
return {
    derive_stats = function()
        return {hp_max = 100, mp_max = 50, attack_interval = 1, attack_reach = 2,
                attack_centre_limit = 2, values = {}}
    end,
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 1, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
}
"#,
            ..Default::default()
        },
        &[player("Striker", 3.1, 4.0)],
    )
    .await;
    let target = arena.npcs[&1];
    for _ in 0..4 {
        if arena.brain(1).await.position[0] > 4.0 {
            break;
        }
        arena.advance(1).await;
    }
    assert_eq!(arena.brain(1).await.position, [5.5, 0.0, 4.0]);
    arena.advance(15).await;
    // The first strike falls while the `AttackStart` is handled (WLD-080, Q-2553).
    arena.bots[0].0.attack_start(target).unwrap();
    let messages = arena.messages(0).await;
    assert!(messages.iter().any(|message| {
        matches!(message, ServerMessage::AttackResult(result) if result.target == target && result.damage == 1)
    }));
    arena.stop().await;
}

#[tokio::test]
async fn q_1452_npc_moving_steps_carry_horizontal_length_over_step_time() {
    let gradient = 0.125;
    let mut arena = Arena::start(
        Fixture {
            spawns: PATH,
            gradient,
            npcs: "step_time = 1.0\n",
            templates: "[[row]]\nid = 1\nnation = 2\nwalk_speed = 2.5\n",
            combat: "[[row]]\nid = 1\nidle_time = 0.1\n",
            ..Default::default()
        },
        &[player("Observer", 4.0, 6.0)],
    )
    .await;
    arena.advance(120).await;
    let moves = arena.moves(0, 1).await;
    // Out along the path in 2.5 m steps (the last 1.5 m step arrives), then back.
    let expected = [
        (6.5, MoveMode::Walk),
        (9.0, MoveMode::Walk),
        (11.5, MoveMode::Walk),
        (13.0, MoveMode::Stop),
        (10.5, MoveMode::Walk),
        (8.0, MoveMode::Walk),
    ];
    assert!(moves.len() >= expected.len(), "{moves:?}");
    let mut from = 4.0_f32;
    for (movement, (x, mode)) in moves.iter().zip(expected) {
        assert_eq!((movement.position[0], movement.mode), (x, mode));
        assert_eq!(movement.position[1], (x + 32.0) * gradient);
        // Horizontal length ÷ step time, not the sloped length or the template speed; none on arrival.
        let speed = (mode == MoveMode::Walk).then_some((x - from).abs());
        assert_eq!(movement.speed, speed, "{movement:?}");
        from = x;
    }
    arena.stop().await;
}

#[tokio::test]
async fn t_wld_06_sixty_seconds_of_states_steps_and_ground_heights() {
    let gradient = 0.125;
    let mut arena = Arena::start(
        Fixture {
            spawns: PATH,
            gradient,
            combat: "[[row]]\nid = 1\nidle_time = 3.0\n",
            ..Default::default()
        },
        &[player("Observer", 4.0, 6.0)],
    )
    .await;
    let mut expected_msgs = Vec::new();
    let mut x = 4.0;
    let mut action = 0;
    let mut state = "standing";
    let mut delay = 60;
    // Advance two ticks at a time to check all 600 thinks over a minute.
    for tick in (2..=1200).step_by(2) {
        arena.advance(2).await;
        let phase = tick % 180;
        let cycle = (tick - 1) / 180;
        if phase == 60 {
            (state, action, delay) = ("moving", tick, 60);
        } else if matches!(phase, 120 | 150 | 0) {
            let east = cycle % 2 == 0;
            x += if east { 3.0 } else { -3.0 };
            let mode = if phase == 0 {
                MoveMode::Stop
            } else {
                MoveMode::Walk
            };
            (state, action, delay) = if phase == 0 {
                ("standing", tick, 60)
            } else {
                ("moving", tick, 30)
            };
            expected_msgs.push((tick as u32, [x, (x + 32.0) * gradient, 4.0], mode));
        }
        let brain = arena.brain(1).await;
        assert_eq!(
            (brain.state, brain.last_action, brain.delay),
            (state, action, delay),
            "tick {tick}"
        );
        assert_eq!(brain.position, [x, (x + 32.0) * gradient, 4.0], "tick {tick}");
    }
    let moves = arena.moves(0, 1).await;
    assert_eq!(
        moves
            .iter()
            .map(|m| (m.tick, m.position, m.mode))
            .collect::<Vec<_>>(),
        expected_msgs
    );
    for m in moves {
        let expected = if (m.tick - 1) / 180 % 2 == 0 {
            std::f32::consts::FRAC_PI_2
        } else {
            3.0 * std::f32::consts::FRAC_PI_2
        };
        assert!((m.heading - expected).abs() < 1e-5);
    }
    arena.stop().await;
}

const WANDER: &str = "
[[spawn]]
template = 1
position = [4.5, 0.0, 4.5]
heading = 0.0
move = 'wander'
";

#[tokio::test]
async fn t_wld_07_wander_modes_return_cut_refusals_and_paths() {
    const FAST: &str = "[[row]]\nid = 1\nnation = 2\nwalk_speed = 12.0\n";
    const IDLE: &str = "[[row]]\nid = 1\nidle_time = 0.1\n";
    let players = [player("Observer", 8.0, 8.0)];
    let wander = "player_radius = 0.0\noffset_min = 3.0\noffset_max = 3.0\n";
    let quadrant = format!("{wander}direction = 'quadrant'\nquadrant = [1, 1]\n");
    let home = [4.5, 0.0, 4.5];
    for settings in [wander, &quadrant] {
        let mut arena = Arena::start(
            Fixture {
                spawns: WANDER,
                wander: settings,
                templates: FAST,
                combat: IDLE,
                ..Default::default()
            },
            &players,
        )
        .await;
        arena.advance(12).await;
        let moves = arena.moves(0, 1).await;
        assert_eq!(moves.len(), 3);
        let mut from = home;
        for movement in &moves[..2] {
            let [x, _, z] = movement.position;
            if settings == wander {
                assert!(((x - from[0]).hypot(z - from[2]) - 3.0).abs() < 1e-5);
            } else {
                assert_eq!([x, z], [from[0] + 3.0, from[2] + 3.0]);
            }
            from = movement.position;
        }
        assert_eq!(moves[2].position, home);
        arena.stop().await;
    }

    let cut = format!("{quadrant}max_from_home = 3.0\ncut_to = 2.0\n");
    let cut_home = home[0] + std::f32::consts::SQRT_2;
    let mut arena = Arena::start(
        Fixture {
            spawns: WANDER,
            wander: &cut,
            templates: FAST,
            combat: IDLE,
            ..Default::default()
        },
        &players,
    )
    .await;
    arena.advance(12).await;
    let moves = arena.moves(0, 1).await;
    assert!(moves.iter().all(|m| (m.position[0] - cut_home).abs() < 1e-5));
    assert!((arena.brain(1).await.position[2] - (home[2] + std::f32::consts::SQRT_2)).abs() < 1e-5);
    arena.stop().await;

    let confined = format!("{WANDER}confine = [3.0, 3.0, 6.0, 6.0]\n");
    let too_far = format!("{quadrant}max_goal = 2.0\n");
    let away = quadrant.replace("player_radius = 0.0", "player_radius = 2.0");
    let mut blocked = vec![1; 100];
    blocked[77] = 0;
    blocked[66] = 0;
    let mut wall = vec![1; 100];
    for row in wall.as_chunks_mut::<10>().0 {
        row[6] = 0;
    }
    for (settings, spawns, cells) in [
        (&too_far, WANDER, None),
        (&quadrant, confined.as_str(), None),
        (&away, WANDER, None),
        (&quadrant, WANDER, Some(blocked.clone())),
        (&quadrant, WANDER, Some(wall)),
    ] {
        let arena = Arena::start(
            Fixture {
                spawns,
                wander: settings,
                templates: FAST,
                combat: IDLE,
                grid: cells
                    .map(|cells| WalkGrid::new([0.0, 0.0], 1.0, 10, 10, Flags::default(), cells).unwrap()),
                ..Default::default()
            },
            &players,
        )
        .await;
        arena.advance(4).await;
        let brain = arena.brain(1).await;
        assert_eq!((brain.state, brain.position), ("standing", home));
        arena.stop().await;
    }
    // Scripted paths ignore walk cells, stop at the confinement edge, then
    // either loop or finish. The blocked cell also lies on the first path.
    for movement in ["path_loop", "path_once"] {
        let path = format!("{WANDER}confine = [2.0, 0.5, 6.0, 8.0]\npath = [[7.5, 7.5], [4.5, 4.5]]\n")
            .replace("'wander'", &format!("'{movement}'"));
        let mut arena = Arena::start(
            Fixture {
                spawns: &path,
                templates: FAST,
                combat: IDLE,
                grid: Some(
                    WalkGrid::new([0.0, 0.0], 1.0, 10, 10, Flags::default(), blocked.clone()).unwrap(),
                ),
                ..Default::default()
            },
            &players,
        )
        .await;
        arena.advance(16).await;
        let moves = arena.moves(0, 1).await;
        assert_eq!(moves.len(), if movement == "path_once" { 2 } else { 4 });
        assert_eq!(moves[0].position, [6.0, 0.0, 6.0]);
        assert_eq!(moves[1].position, home);
        arena.stop().await;
    }
}

/// T-WLD-07 with `wander.route = outside_area` (Q-1458). Quadrant wanders of +3 m on both axes from (4.5, 4.5)
/// aim at (7.5, 7.5), whose cell is blocked; (6.5, 6.5) is blocked too.
#[tokio::test]
async fn t_wld_07_q1458_outside_area_routes_only_uncut_far_wanders_from_outside() {
    const SLOW: &str = "[[row]]\nid = 1\nnation = 2\nwalk_speed = 1.0\n";
    const FAST: &str = "[[row]]\nid = 1\nnation = 2\nwalk_speed = 12.0\n";
    // A 4.2 m walk step: the goal (4.24 m) is farther than one step.
    const NEAR: &str = "[[row]]\nid = 1\nnation = 2\nwalk_speed = 2.8\n";
    let spawn = |corner: f32| {
        format!(
            "[[spawn]]\ntemplate = 1\narea = {{ rect = [{corner:?}, {corner:?}, {corner:?}, {corner:?}] }}\n\
             heading = 0.0\nmove = 'wander'\n"
        )
    };
    let inside = spawn(4.5);
    let elsewhere = spawn(1.5);
    let confined = format!("{}confine = [3.0, 3.0, 9.0, 9.0]\n", spawn(3.0));
    let quadrant = "player_radius = 0.0\ndirection = 'quadrant'\nquadrant = [1, 1]\noffset_min = 3.0\noffset_max = 3.0\n";
    let cut = format!("{quadrant}max_from_home = 5.0\ncut_to = 7.0\n");
    let both_blocked = {
        let mut cells = vec![1; 100];
        cells[77] = 0;
        cells[66] = 0;
        cells
    };
    let centre_blocked = {
        let mut cells = vec![1; 100];
        cells[66] = 0;
        cells
    };
    let start = [4.5, 0.0, 4.5];
    let diagonal_step = 4.5 + 1.5 / std::f32::consts::SQRT_2;
    enum Expect {
        Stays,
        StraightStep,
        Arrives,
        Routed,
    }
    /// Route, spawns, wander settings, templates, walk cells and the expected first move.
    type Case<'a> = (&'a str, &'a str, &'a str, &'a str, &'a [u8], Expect);
    let cases: [Case<'_>; 8] = [
        // A start inside the spawn rectangle walks straight to the blocked goal; `always` refuses it.
        ("always", &inside, quadrant, SLOW, &both_blocked, Expect::Stays),
        (
            "outside_area",
            &inside,
            quadrant,
            SLOW,
            &both_blocked,
            Expect::StraightStep,
        ),
        // The confine is the area when there is one.
        (
            "outside_area",
            &confined,
            quadrant,
            SLOW,
            &both_blocked,
            Expect::StraightStep,
        ),
        // From outside the area an uncut far goal is tested and routed.
        (
            "outside_area",
            &elsewhere,
            quadrant,
            SLOW,
            &both_blocked,
            Expect::Stays,
        ),
        (
            "outside_area",
            &elsewhere,
            quadrant,
            SLOW,
            &centre_blocked,
            Expect::Routed,
        ),
        // A cut wander, whose goal (6.45, 6.45) is blocked, goes straight.
        (
            "outside_area",
            &elsewhere,
            &cut,
            SLOW,
            &both_blocked,
            Expect::StraightStep,
        ),
        // One walk step is walk_speed x step_time: a goal just beyond a 4.2 m step is tested.
        (
            "outside_area",
            &elsewhere,
            quadrant,
            NEAR,
            &both_blocked,
            Expect::Stays,
        ),
        // A goal within one 18 m walk step goes straight.
        (
            "outside_area",
            &elsewhere,
            quadrant,
            FAST,
            &both_blocked,
            Expect::Arrives,
        ),
    ];
    for (route, spawns, wander, templates, cells, expected) in cases {
        let wander = format!("{wander}route = '{route}'\n");
        let arena = Arena::start(
            Fixture {
                spawns,
                wander: &wander,
                templates,
                combat: "[[row]]\nid = 1\nidle_time = 0.1\n",
                grid: Some(WalkGrid::new([0.0, 0.0], 1.0, 10, 10, Flags::default(), cells.to_vec()).unwrap()),
                ..Default::default()
            },
            &[player("Observer", 8.0, 8.0)],
        )
        .await;
        arena.command(Command::MoveNpc(arena.npcs[&1], start)).await;
        arena.advance(6).await;
        let [x, _, z] = arena.brain(1).await.position;
        let case = format!("{route} {spawns} {wander}");
        match expected {
            Expect::Stays => assert_eq!([x, z], [4.5, 4.5], "{case}"),
            Expect::StraightStep => {
                assert!(
                    (x - diagonal_step).abs() < 1e-5 && (z - diagonal_step).abs() < 1e-5,
                    "{x} {z} {case}"
                );
            }
            Expect::Arrives => assert_eq!([x, z], [7.5, 7.5], "{case}"),
            Expect::Routed => {
                // The route through cell centres leaves the straight diagonal.
                assert_ne!([x, z], [4.5, 4.5], "{case}");
                assert!(
                    (x - diagonal_step).abs() > 1e-3 || (z - diagonal_step).abs() > 1e-3,
                    "{x} {z}"
                );
            }
        }
        arena.stop().await;
    }
}

#[tokio::test]
async fn wld_054_wander_cycle_anchor_survives_chase_and_returns_after_cut() {
    let settings =
        "player_radius = 0.0\norigin = 'cycle'\ndirection = 'quadrant'\noffset_min = 3.0\noffset_max = 3.0\n";
    for cut in [false, true] {
        let wander = if cut {
            format!("{settings}return_every = 0\nmax_from_home = 9.0\ncut_to = 2.0\n")
        } else {
            settings.to_owned()
        };
        let arena = Arena::start(
            Fixture {
                spawns: WANDER,
                npcs: "give_up = 'stand'\n",
                wander: &wander,
                templates: "[[row]]\nid = 1\nnation = 2\nwalk_speed = 12.0\nrun_speed = 2.0\n",
                combat: "[[row]]\nid = 1\nidle_time = 0.1\nattack_range = 0.0\n",
                ..Default::default()
            },
            &[player("Runner", 18.0, 4.0)],
        )
        .await;
        let npc = arena.npcs[&1];
        let target = arena.bots[0].1;
        arena.command(Command::MoveNpc(npc, [5.75, 0.0, 4.5])).await;
        arena.advance(4).await;
        let first_goal = [8.75, 0.0, 7.5];
        assert_eq!(arena.brain(1).await.position, first_goal);
        if cut {
            arena.advance(4).await;
            let [x, _, z] = arena.brain(1).await.position;
            assert!((x - (first_goal[0] + std::f32::consts::SQRT_2)).abs() < 1e-5);
            assert!((z - (first_goal[2] + std::f32::consts::SQRT_2)).abs() < 1e-5);
        } else {
            arena
                .command(Command::OrderNpc {
                    npc,
                    target,
                    leash: 40.0,
                })
                .await;
            arena.advance(4).await;
            let chasing = arena.brain(1).await;
            assert_eq!((chasing.state, chasing.target), ("tracing", Some(target)));
            assert_ne!(chasing.position, first_goal);
            arena.command(Command::Kill(target)).await;
            let expected = [chasing.position[0] + 3.0, 0.0, chasing.position[2] + 3.0];
            let mut resumed = arena.brain(1).await;
            for _ in 0..4 {
                if resumed.position == expected {
                    break;
                }
                arena.advance(2).await;
                resumed = arena.brain(1).await;
            }
            assert_eq!(resumed.target, None);
            assert_eq!(resumed.position, expected);
        }
        arena.advance(4).await;
        assert_eq!(arena.brain(1).await.position, [5.0, 0.0, 4.0]);
        arena.stop().await;
    }
}

#[tokio::test]
async fn wld_055_paths_use_wander_starting_conditions() {
    for movement in ["path_loop", "path_once"] {
        for (needs_range, search_range, player_radius, walks) in [
            (true, 0.0, 0.0, false),
            (true, 1.0, 0.0, true),
            (false, 0.0, 0.0, true),
            (false, 0.0, 1.0, false),
        ] {
            let arena = Arena::start(
                Fixture {
                    spawns: &PATH.replace("path_loop", movement),
                    wander: &format!("needs_search_range = {needs_range}\nplayer_radius = {player_radius:?}"),
                    templates: "[[row]]\nid = 1\nwalk_speed = 12.0\n",
                    combat: &format!("[[row]]\nid = 1\nidle_time = 0.1\nsearch_range = {search_range:?}"),
                    ..Default::default()
                },
                &[player("Observer", 8.0, 8.0)],
            )
            .await;
            arena.advance(4).await;
            assert_eq!(
                arena.brain(1).await.position,
                [if walks { 13.0 } else { 4.0 }, 0.0, 4.0]
            );
            arena.stop().await;
        }
    }
}

const AT_TEN: &str = "
[[spawn]]
template = 1
position = [10.0, 0.0, 10.0]
heading = 0.0
";
const AGGRO: &str = "
[[row]]
id = 1
search_range = 16.0
chase_range = 5.0
aggression = 'aggressive'
";

#[tokio::test]
async fn t_wld_08_picks_ties_late_filters_gm_protection_and_forget() {
    let players = [
        player("First", 15.0, 10.0),
        player("Second", 8.0, 10.0),
        player("Third", 10.0, 8.0),
    ];
    for (pick, expected) in [("nearest", 1), ("farthest", 0)] {
        let settings = format!("search_pick = '{pick}'\n");
        let arena = Arena::start(
            Fixture {
                npcs: &settings,
                combat: AGGRO,
                spawns: AT_TEN,
                ..Default::default()
            },
            &players,
        )
        .await;
        arena.advance(2).await;
        let brain = arena.brain(1).await;
        assert_eq!(
            (brain.state, brain.target),
            ("attacking", Some(arena.bots[expected].1))
        );
        arena.stop().await;
    }
    let ties = [player("First", 8.0, 10.0), player("Second", 10.0, 8.0)];
    let arena = Arena::start(
        Fixture {
            npcs: "search_pick = 'farthest'\n",
            combat: AGGRO,
            spawns: AT_TEN,
            ..Default::default()
        },
        &ties,
    )
    .await;
    arena.advance(2).await;
    assert_eq!(arena.brain(1).await.target, Some(arena.bots[1].1));
    arena.stop().await;

    for (aggression, late, seed_current, forget, expected) in [
        ("passive", false, false, false, Some(1)),
        ("passive", true, false, true, None),
        ("passive", true, false, false, None),
        ("passive_family", false, true, false, Some(1)),
    ] {
        let combat = AGGRO.replace("'aggressive'", &format!("'{aggression}'"));
        let settings = format!(
            "search_pick = 'farthest'\nsearch_filter_late = {late}\nforget_on_empty_search = {forget}\n"
        );
        let arena = Arena::start(
            Fixture {
                npcs: &settings,
                combat: &combat,
                spawns: AT_TEN,
                ..Default::default()
            },
            &players[..2],
        )
        .await;
        let npc = arena.npcs[&1];
        let player = arena.bots[1].1;
        if seed_current {
            arena
                .command(Command::SeedSearchTarget { npc, target: player })
                .await;
        } else {
            arena
                .command(Command::RecordNpcDamage { npc, striker: player })
                .await;
        }
        arena.advance(2).await;
        assert_eq!(
            arena.brain(1).await.target,
            expected.map(|index| arena.bots[index].1)
        );
        let (_, _, total, damage) = arena.damage(1).await;
        assert_eq!(total, u64::from(!forget && !seed_current));
        assert_eq!(
            damage.contains_key(&arena.characters[1]),
            !forget && !seed_current
        );
        arena.stop().await;
    }

    let marked = [
        Player {
            gm: true,
            ..player("Operator", 11.0, 10.0)
        },
        player("Protected", 12.0, 10.0),
        player("Normal", 13.0, 10.0),
    ];
    for (ignore_gm, ignore_protected, expected) in [(true, true, 2), (false, true, 0), (true, false, 1)] {
        let settings = format!("ignore_gm = {ignore_gm}\nignore_protected = {ignore_protected}\n");
        let arena = Arena::start(
            Fixture {
                npcs: &settings,
                combat: AGGRO,
                spawns: AT_TEN,
                ..Default::default()
            },
            &marked,
        )
        .await;
        arena.command(Command::Protect(arena.bots[1].1, true)).await;
        arena.advance(2).await;
        assert_eq!(arena.brain(1).await.target, Some(arena.bots[expected].1));
        arena.stop().await;
    }
}

#[tokio::test]
async fn t_wld_08_activity_refresh_and_guard_exception() {
    let spawns = format!(
        "{AT_TEN}
[[spawn]]
template = 2
position = [10.0, 0.0, 11.0]
heading = 0.0
"
    );
    let combat = format!(
        "{AGGRO}
[[row]]
id = 2
search_range = 16.0
aggression = 'aggressive'
attack_range = 0.0
flags = ['guard', 'ignore_players']
"
    );
    let arena = Arena::start(
        Fixture {
            npcs: "activity_region = 8.0\nactivity_refresh = 1.0\n",
            templates: "[[row]]\nid = 1\nnation = 2\n[[row]]\nid = 2\nnation = 3\nrun_speed = 0.0\n",
            combat: &combat,
            spawns: &spawns,
            ..Default::default()
        },
        &[player("Outside", 7.5, 10.0), player("Inside", 13.0, 10.0)],
    )
    .await;
    arena.advance(2).await;
    assert_eq!(arena.brain(1).await.target, None);
    assert_eq!(arena.brain(2).await.target, Some(arena.npcs[&1]));
    arena.advance(18).await;
    assert_eq!(arena.brain(1).await.target, Some(arena.bots[0].1));
    arena.stop().await;
}

#[tokio::test]
async fn wld_062_guard_search_prioritizes_players_and_falls_back_to_npcs() {
    for player_first in [false, true] {
        let mut arena = Arena::start(
            Fixture {
                npcs: &format!(
                    "guard_players_first = {player_first}\nsearch_pick = 'farthest'\nignore_gm = false\nforget_on_empty_search = true\n"
                ),
                templates: "[[row]]\nid = 1\nnation = 2\n[[row]]\nid = 2\nnation = 3\n",
                combat: "[[row]]\nid = 1\naggression = 'aggressive'\nsearch_range = 16.0\nflags = ['guard']\n\
                         [[row]]\nid = 2\n",
                spawns: &format!("{AT_TEN}[[spawn]]\ntemplate = 2\nposition = [16.0, 0.0, 10.0]\n"),
                ..Default::default()
            },
            &[Player { gm: true, ..player("Target", 12.0, 10.0) }],
        )
        .await;
        let guard = arena.npcs[&1];
        let enemy = arena.npcs[&2];
        let target = arena.bots[0].1;
        arena
            .command(Command::RecordNpcDamage {
                npc: guard,
                striker: target,
            })
            .await;
        arena.advance(2).await;
        assert_eq!(
            arena.brain(1).await.target,
            Some(if player_first { target } else { enemy })
        );
        if player_first {
            arena.gm_command(0, "invisible on").await;
            arena.advance(8).await;
            assert_eq!(arena.brain(1).await.target, Some(enemy));
            assert_eq!(arena.damage(1).await.3[&arena.characters[0]], 1);
        }
        arena.stop().await;
    }
}

#[tokio::test]
async fn t_wld_08_region_block_takes_only_the_neighbouring_quarter() {
    for (x, z, qx, qz) in [
        (18., 18., -1., -1.),
        (22., 18., 1., -1.),
        (18., 22., -1., 1.),
        (22., 22., 1., 1.),
    ] {
        let spawn = format!("[[spawn]]\ntemplate = 1\nposition = [{x:.1}, 0.0, {z:.1}]\n");
        let players = [
            player("Ignored", x - qx * 6.5, z - qz * 6.5),
            player("Diagonal", x + qx * 6.5, z + qz * 6.5),
            player("Sleeper", x, z),
        ];
        let arena = Arena::start(Fixture {
            npcs: "activity_region = 8.0\nactivity_refresh = 1.0\nsearch_scope = 'region_block'\nsearch_pick = 'farthest'\n",
            combat: AGGRO, spawns: &spawn, ..Default::default()
        }, &players).await;
        arena.advance(20).await;
        assert_eq!(arena.brain(1).await.target, Some(arena.bots[1].1));
        arena.stop().await;
    }
}

#[tokio::test]
async fn failed_grid_chase_can_resume_a_path() {
    let mut cells = vec![1; 100];
    for row in cells.as_chunks_mut::<10>().0 {
        row[6] = 0;
    }
    let path = PATH.replace("13.0, 4.0", "5.0, 4.0");
    for (enabled, needs_search_range, expected) in [
        (false, false, "standing"),
        (true, false, "moving"),
        (true, true, "standing"),
    ] {
        let arena = Arena::start(
            Fixture {
                npcs: &format!("move_on_failed_chase = {enabled}\nstep_time = 0.2\nchase_gap = 0.0"),
                wander: &format!("player_radius = 0.0\nneeds_search_range = {needs_search_range}"),
                combat: "[[row]]\nid = 1\nflags = ['grid_chase']",
                spawns: &path,
                grid: Some(WalkGrid::new([0.0, 0.0], 1.0, 10, 10, Flags::default(), cells.clone()).unwrap()),
                ..Default::default()
            },
            &[player("Target", 8.0, 4.0)],
        )
        .await;
        arena
            .command(Command::OrderNpc {
                npc: arena.npcs[&1],
                target: arena.bots[0].1,
                leash: 16.0,
            })
            .await;
        arena.advance(2).await;
        let brain = arena.brain(1).await;
        assert_eq!((brain.state, brain.target), (expected, None));
        if expected == "moving" {
            assert_eq!(brain.delay, 4);
        }
        arena.stop().await;
    }
}

const CHASE_TEMPLATES: &str = "[[row]]\nid = 1\nnation = 2\nrun_speed = 2.0\nwalk_speed = 1.0\n";
/// `attack_range` is set to the 2 m these chase distances were laid out for; unset it would be
/// `npc.melee_reach` + `body_radius` (Q-1781).
const CHASE_COMBAT: &str = "[[row]]\nid = 1\nmp_max = 10\nchase_range = 5.0\nattack_range = 2.0\n";

#[tokio::test]
async fn t_wld_03_wander_chase_and_leash_return() {
    let mut arena = Arena::start(Fixture {
        npcs: "chase_gap = 0.0\n",
        templates: "[[row]]\nid = 1\nnation = 2\nrun_speed = 2.0\n[[row]]\nid = 2\nwalk_speed = 12.0\n",
        combat: &format!("{CHASE_COMBAT}[[row]]\nid = 2\nidle_time = 0.1\n"),
        spawns: &format!("{AT_TEN}{}", WANDER.replace("template = 1", "template = 2")),
        wander: "direction = 'quadrant'\noffset_min = 3.0\noffset_max = 3.0\nmax_from_home = 5.0\ncut_to = 4.0\n",
        ..Default::default()
    }, &[player("Runner", 4.0, 10.0)]).await;
    arena.strike(0, 1).await;
    assert_eq!(arena.brain(1).await.state, "tracing");
    arena.advance(2).await;
    assert_eq!(arena.brain(1).await.position, [7.0, 0.0, 10.0]);
    arena.advance(30).await;
    let brain = arena.brain(1).await;
    assert!(brain.returning);
    assert_eq!(brain.target, None);
    arena.advance(32).await;
    assert_eq!(arena.brain(1).await.position, [10.0, 0.0, 10.0]);
    assert_eq!(arena.brain(1).await.state, "standing");
    assert_eq!(
        arena.damage(1).await,
        (100, 10, 1, BTreeMap::from([(arena.characters[0], 1)]))
    );
    let messages = arena.messages(0).await;
    let moves = |template| {
        messages.iter().filter_map(move |message| match message {
            ServerMessage::EntityMove(movement) if movement.id == template => Some(movement),
            _ => None,
        })
    };
    assert_eq!(
        moves(arena.npcs[&1])
            .map(|m| (m.tick, m.mode))
            .collect::<Vec<_>>(),
        [
            (2, MoveMode::Run),
            (32, MoveMode::Stop),
            (34, MoveMode::Walk),
            (64, MoveMode::Stop)
        ]
    );
    let wandered: Vec<_> = moves(arena.npcs[&2]).collect();
    assert!(!wandered.is_empty());
    assert!(wandered.iter().all(|m| {
        let [x, _, z] = m.position;
        (x - 4.5).hypot(z - 4.5) <= 5.0
    }));
    arena.stop().await;
}

#[tokio::test]
async fn t_wld_09_target_leash_stand_damage_credit_and_order_override() {
    let players = [player("Runner", 4.0, 10.0)];
    for (ordered, target_leash, tracks) in [(false, true, false), (true, true, true), (false, false, true)] {
        let settings = format!(
            "chase_gap = 0.0\ngive_up = 'stand'\nleash_from = '{}'\n",
            if target_leash { "target" } else { "home" }
        );
        let arena = Arena::start(
            Fixture {
                npcs: &settings,
                templates: CHASE_TEMPLATES,
                combat: CHASE_COMBAT,
                spawns: AT_TEN,
                ..Default::default()
            },
            &players,
        )
        .await;
        let npc = arena.npcs[&1];
        let target = arena.bots[0].1;
        if ordered {
            arena
                .command(Command::RecordNpcDamage { npc, striker: target })
                .await;
            arena
                .command(Command::OrderNpc {
                    npc,
                    target,
                    leash: 6.0,
                })
                .await;
        } else {
            arena.strike(0, 1).await;
        }
        arena.advance(4).await;
        let brain = arena.brain(1).await;
        assert_eq!(brain.target == Some(target), tracks);
        assert_eq!(brain.position[0], if tracks { 7.0 } else { 10.0 });
        assert!(!brain.returning);
        if !tracks {
            assert_eq!(brain.state, "standing");
            assert_eq!(arena.damage(1).await.0, 99);
        }
        arena.stop().await;
    }
}

/// T-WLD-09 (Q-1455): an NPC 5 m above a player 3 m away finds it within a 4 m search range only when
/// `npc.distance = horizontal`.
#[tokio::test]
async fn t_wld_09_q1455_horizontal_npc_distance_finds_a_player_below() {
    for (distance, found) in [("3d", false), ("horizontal", true)] {
        let npcs = format!("distance = '{distance}'\n");
        let arena = Arena::start(
            Fixture {
                npcs: &npcs,
                combat: "[[row]]\nid = 1\nsearch_range = 4.0\naggression = 'aggressive'\n",
                spawns: AT_TEN,
                ..Default::default()
            },
            &[player("Below", 13.0, 10.0)],
        )
        .await;
        arena
            .command(Command::MoveNpc(arena.npcs[&1], [10.0, 5.0, 10.0]))
            .await;
        arena.advance(4).await;
        let brain = arena.brain(1).await;
        assert_eq!(
            brain.target == Some(arena.bots[0].1),
            found,
            "{distance} {brain:?}"
        );
        arena.stop().await;
    }
}

#[tokio::test]
async fn wld_056_chase_slots_follow_a_moving_target_and_release_on_loss() {
    let templates = "[[row]]\nid = 1\nnation = 2\nrun_speed = 12.0\nbody_radius = 0.0\n\
                     [[row]]\nid = 2\nnation = 2\nrun_speed = 12.0\nbody_radius = 0.0\n";
    let combat = "[[row]]\nid = 1\nattack_range = 0.0\nflags = ['reserve_slot']\n\
                  [[row]]\nid = 2\nattack_range = 0.0\nflags = ['reserve_slot']\n";
    let mut arena = Arena::start(
        Fixture {
            npcs: "reserve_chase_slots = true\nchase_slots = 2\nchase_gap = 0.25\nstep_time = 0.1\ngive_up = 'stand'\n",
            templates,
            combat,
            spawns: &format!("{AT_TEN}[[spawn]]\ntemplate = 2\nposition = [11.0, 0.0, 10.0]\n"),
            ..Default::default()
        },
        &[Player { gm: true, ..player("Runner", 14.0, 10.0) }],
    )
    .await;
    let target = arena.bots[0].1;
    let order = |template| Command::OrderNpc {
        npc: arena.npcs[&template],
        target,
        leash: 20.0,
    };
    let initial = [order(1), order(2)];
    let reversed = [order(2), order(1)];
    for command in initial {
        arena.command(command).await;
    }
    arena.advance(16).await;
    assert_eq!(arena.brain(1).await.position, [13.75, 0.0, 10.0]);
    assert_eq!(arena.brain(2).await.position, [14.25, 0.0, 10.0]);

    arena.bots[0]
        .0
        .move_input(input([14.5, 0.0, 10.0], 0, MoveMode::Walk, None))
        .unwrap();
    arena.messages(0).await;
    arena.advance(4).await;
    assert_eq!(arena.brain(1).await.position, [14.25, 0.0, 10.0]);
    // The target moved past both chasers. NPC 2 still uses its east slot.
    assert_eq!(arena.brain(2).await.position, [14.75, 0.0, 10.0]);

    arena.gm_command(0, "invisible on").await;
    arena.advance(4).await;
    for (template, x) in [(1, 10.0), (2, 11.0)] {
        assert_eq!(arena.brain(template).await.target, None);
        arena
            .command(Command::MoveNpc(arena.npcs[&template], [x, 0.0, 10.0]))
            .await;
    }
    arena.gm_command(0, "invisible off").await;
    for command in reversed {
        arena.command(command).await;
    }
    arena.advance(16).await;
    assert_eq!(arena.brain(2).await.position, [14.25, 0.0, 10.0]);
    assert_eq!(arena.brain(1).await.position, [14.75, 0.0, 10.0]);
    arena.stop().await;
}

#[tokio::test]
async fn t_wld_10_no_change_family_boss_retarget_and_reaction_distances() {
    let mut templates = String::new();
    let mut combat = String::new();
    let mut spawns = String::new();
    for (id, nation, x, opt) in [
        (
            1,
            2,
            10.0,
            "aggression = 'passive_family'\nfamily = 7\nsearch_range = 4.0\nchase_range = 4.0",
        ),
        (2, 2, 12.0, "family = 7"),
        (3, 2, 15.0, "family = 7"),
        (4, 2, 11.0, "family = 8"),
        (5, 2, 9.5, "family = 7"),
        (6, 2, 9.0, "family = 7\naggression = 'peaceful'"),
        (
            7,
            2,
            9.0,
            "family = 7\naggression = 'peaceful'\nflags = ['object']",
        ),
        (8, 1, 10.0, ""),
        (9, 2, 10.0, "hp_max = 1"),
        (10, 2, 10.0, ""),
        (
            11,
            2,
            7.0,
            "aggression = 'peaceful'\nflags = ['boss']\nsearch_range = 4.0\nchase_range = 5.0",
        ),
        (12, 2, 8.0, "family = 8"),
    ] {
        writeln!(templates, "[[row]]\nid = {id}\nnation = {nation}").unwrap();
        if id == 1 {
            writeln!(templates, "run_speed = 0.0").unwrap();
        }
        // The 2 m range these distances were laid out for (before Q-1781 resolved an unset range to
        // `npc.melee_reach` + `body_radius`).
        writeln!(combat, "[[row]]\nid = {id}\nattack_range = 2.0\n{opt}").unwrap();
        writeln!(
            spawns,
            "[[spawn]]\ntemplate = {id}\nposition = [{x:.1}, 0.0, 10.0]\nheading = 0.0"
        )
        .unwrap();
    }
    let arena = Arena::start(
        Fixture {
            leash: "react_max = 9.0\n",
            templates: &templates,
            combat: &combat,
            spawns: &spawns,
            ..Default::default()
        },
        &[
            player("Close", 11.0, 10.0),
            player("Medium", 18.0, 10.0),
            player("Distant", 20.0, 10.0),
            Player {
                gm: true,
                ..player("Operator", 10.0, 10.0)
            },
        ],
    )
    .await;
    let (close, medium) = (arena.bots[0].1, arena.bots[1].1);
    arena
        .command(Command::OrderNpc {
            npc: arena.npcs[&5],
            target: medium,
            leash: 40.0,
        })
        .await;
    arena.strike(0, 1).await;
    assert_eq!(arena.brain(1).await.state, "fighting");
    let ally = arena.brain(2).await;
    assert_eq!(
        (ally.target, ally.state, ally.delay),
        (Some(close), "tracing", 30)
    );
    assert_eq!(arena.brain(5).await.target, Some(medium));
    for id in [3, 4, 6, 7] {
        assert_eq!(arena.brain(id).await.target, None, "NPC {id}");
    }
    // The helper waits out its step time (30 ticks), then acts once. Close is 1 m away, inside
    // its melee reach (3 m + 0.5 m body radius) and attack range (2 m): tracing tests reach
    // before stepping (WLD-052, Q-1576), so it goes fighting where it stands, with no step.
    arena.advance(29).await;
    let waiting = arena.brain(2).await;
    assert_eq!(
        (waiting.position, waiting.state, waiting.last_action),
        ([12.0, 0.0, 10.0], "tracing", ally.last_action)
    );
    arena.advance(1).await;
    let acted = arena.brain(2).await;
    assert_eq!(
        (acted.position, acted.state, acted.target, acted.delay),
        ([12.0, 0.0, 10.0], "fighting", Some(close), 0)
    );
    assert_eq!(acted.last_action, ally.last_action + 30);

    arena.command(Command::FaintNpc(arena.npcs[&2])).await;
    arena.strike(1, 1).await; // HP 98: keep the current target.
    assert_eq!(arena.brain(1).await.target, Some(close));
    assert_eq!(arena.brain(2).await.state, "fainting");
    arena.strike(1, 1).await; // HP 97: switch and call the family.
    assert_eq!(arena.brain(1).await.target, Some(medium));
    assert_eq!(arena.brain(2).await.target, Some(close));
    assert_eq!(arena.brain(2).await.state, "fainting");
    arena.advance(20).await;
    assert_eq!(arena.brain(2).await.state, "standing");
    arena.strike(1, 1).await; // Already targeting Medium: call the family again.
    assert_eq!(arena.brain(2).await.target, Some(medium));
    assert_eq!(arena.brain(2).await.state, "tracing");

    for (player, npc) in [(0, 7), (0, 8), (3, 10)] {
        arena.strike(player, npc).await;
        assert_eq!(arena.brain(npc).await.target, None);
        assert_eq!(arena.damage(npc).await.2, 1);
    }
    arena.command(Command::FaintNpc(arena.npcs[&10])).await;
    arena.strike(0, 10).await;
    assert_eq!(arena.brain(10).await.target, None);
    assert_eq!(arena.brain(10).await.state, "fainting");
    assert_eq!(arena.damage(10).await.2, 2);

    arena.strike(0, 9).await;
    let killed = arena.brain(9).await;
    arena.strike(1, 9).await;
    assert_eq!(killed.state, "dead");
    assert_eq!(arena.brain(9).await.target, killed.target);
    assert_eq!(arena.damage(9).await.2, 1);

    arena.strike(1, 3).await;
    assert_eq!(arena.brain(3).await.state, "fighting"); // 3 m <= 2 * 2 m
    arena.strike(1, 4).await;
    assert_eq!(arena.brain(4).await.state, "tracing");
    arena.strike(2, 6).await;
    assert_eq!(arena.brain(6).await.state, "standing"); // 11 m >= react_max
    assert_eq!(arena.brain(6).await.target, Some(arena.bots[2].1));

    // A peaceful boss can call an idle NPC from a different family.
    arena.strike(0, 11).await;
    assert_eq!(arena.brain(12).await.target, Some(close));
    assert_eq!(arena.brain(12).await.state, "tracing");
    assert_eq!(arena.brain(3).await.target, Some(medium)); // Outside the boss's radius.
    arena.stop().await;
}

#[tokio::test]
async fn wld_067_calls_for_help_visit_intersecting_regions_then_check_chase_range() {
    let mut templates = String::new();
    let mut combat = String::new();
    let mut spawns = String::new();
    for (id, x, options) in [
        (1, 14.0, "search_range = 2.0\nchase_range = 9.0"),
        (2, 20.0, "search_range = 8.0\nchase_range = 32.0"),
        (3, 7.5, ""),
        (4, 23.5, ""),
    ] {
        writeln!(templates, "[[row]]\nid = {id}\nnation = 2").unwrap();
        writeln!(
            combat,
            "[[row]]\nid = {id}\naggression = 'passive_family'\nfamily = 7\n{options}"
        )
        .unwrap();
        writeln!(
            spawns,
            "[[spawn]]\ntemplate = {id}\nposition = [{x:?}, 0.0, 10.0]"
        )
        .unwrap();
    }
    for restricted in [false, true] {
        let arena = Arena::start(
            Fixture {
                npcs: &format!("activity_region = 8.0\nassist_search_regions = {restricted}\n"),
                templates: &templates,
                combat: &combat,
                spawns: &spawns,
                ..Default::default()
            },
            &[player("Striker", 14.5, 10.0)],
        )
        .await;
        let target = arena.bots[0].1;
        arena.strike(0, 1).await;
        let helper = arena.brain(2).await;
        // The caller's square reaches x = 16 exactly. The helper is inside that region.
        assert_eq!(
            (helper.target, helper.state, helper.delay),
            (Some(target), "tracing", 30)
        );
        assert_eq!(arena.brain(3).await.target, (!restricted).then_some(target));
        // NPC 4 is in a visited region and outside the caller's chase range.
        assert_eq!(arena.brain(4).await.target, None);
        arena.stop().await;
    }
}

#[tokio::test]
async fn wld_084_npc_basic_strike_overkill_uses_profile_setting() {
    const DAMAGE: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 40, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
}
"#;
    let spawns = format!("{AT_TEN}[[spawn]]\ntemplate = 2\nposition = [11.0, 0.0, 10.0]\n");
    for (count_overkill, credited) in [(false, 10), (true, 40)] {
        let mut arena = Arena::start(
            Fixture {
                npcs: &format!("count_npc_overkill = {count_overkill}\n"),
                templates: "[[row]]\nid = 1\nnation = 2\n[[row]]\nid = 2\nnation = 3\n",
                combat: "[[row]]\nid = 1\n[[row]]\nid = 2\naggression = 'peaceful'\nhp_max = 10\n",
                spawns: &spawns,
                rules: DAMAGE,
                ..Default::default()
            },
            &[player("Witness", 8.0, 8.0)],
        )
        .await;
        let (npc, target) = (arena.npcs[&1], arena.npcs[&2]);
        assert_eq!(arena.damage(2).await.0, 10);
        arena
            .command(Command::OrderNpc {
                npc,
                target,
                leash: 30.0,
            })
            .await;
        arena.advance(6).await;
        let result = arena
            .messages(0)
            .await
            .into_iter()
            .find_map(|msg| match msg {
                ServerMessage::AttackResult(hit) if hit.attacker == npc && hit.target == target => Some(hit),
                _ => None,
            })
            .unwrap();
        assert_eq!(result.kind, Some(cs_bot::proto::AttackKind::Strike));
        assert_eq!((result.damage, result.target_hp_pct), (10, 0));
        assert_eq!(arena.damage(2).await, (0, 0, credited, BTreeMap::new()));
        arena.stop().await;
    }
}

const WARPS_AI: &str = "
[[warp]]
id = 1
trigger = { circle = [4.4, 10.0, 0.1] }
to_zone = 1
to_position = [20.0, 0.0, 10.0]

[[warp]]
id = 2
trigger = { circle = [4.8, 10.0, 0.1] }
to_zone = 1
to_position = [14.0, 0.0, 10.0]

[[warp]]
id = 3
trigger = { circle = [14.4, 10.0, 0.1] }
to_zone = 2
to_position = [24.0, 0.0, 24.0]
";

#[tokio::test]
async fn t_wld_17_warp_rule_teleport_zone_change_and_dead_player() {
    let mut arena = Arena::start(
        Fixture {
            spawns: &format!("{AT_TEN}{WARPS_AI}"),
            templates: CHASE_TEMPLATES,
            // The 2 m range the distances here were laid out for (Q-1781).
            combat: "[[row]]\nid = 1\nattack_range = 2.0\n",
            ..Default::default()
        },
        &[
            player("Runner", 4.0, 10.0),
            Player {
                dead: true,
                ..player("Doomed", 4.4, 10.0)
            },
            player("Observer", 8.0, 10.0),
        ],
    )
    .await;
    let runner = arena.bots[0].1;
    let dead = arena.bots[1].1;
    arena.strike(0, 1).await;
    arena.bots[0]
        .0
        .move_input(input([4.4, 0.0, 10.0], 0, MoveMode::Walk, None))
        .unwrap();
    arena.messages(0).await;
    arena.advance(2).await;
    assert_eq!(arena.brain(1).await.target, Some(runner));
    assert!(
        !arena
            .messages(0)
            .await
            .iter()
            .any(|msg| matches!(msg, ServerMessage::Teleport(_) | ServerMessage::MoveCorrection(_)))
    );

    arena.bots[1]
        .0
        .move_input(input([4.8, 0.0, 10.0], 0, MoveMode::Walk, None))
        .unwrap();
    arena.bots[1]
        .0
        .send(ClientMessage::GmCommand(cs_bot::proto::GmCommand {
            line: "/unknown".into(),
        }))
        .unwrap();
    timeout(WAIT, async {
        loop {
            if matches!(arena.bots[1].0.recv().await.unwrap(), ServerMessage::GmResult(_)) {
                break;
            }
        }
    })
    .await
    .unwrap(); // The dead player's input reached the server before this reply.
    arena.advance(2).await;
    assert_eq!(arena.server.zone_identity_for_test(WORLD, "Doomed").unwrap().2, 1);
    assert!(
        !arena
            .messages(2)
            .await
            .iter()
            .any(|msg| matches!(msg, ServerMessage::EntityMove(m) if m.id == dead))
    );

    arena.command(Command::Protect(runner, true)).await;
    arena.bots[0]
        .0
        .move_input(input([4.8, 0.0, 10.0], 1, MoveMode::Walk, None))
        .unwrap();
    arena.messages(0).await;
    arena.advance(2).await;
    assert!(
        arena
            .messages(0)
            .await
            .iter()
            .any(|msg| matches!(msg, ServerMessage::Teleport(m) if m.position == [14.0, 0.0, 10.0]))
    );
    let brain = arena.brain(1).await;
    assert!(brain.returning);
    assert_eq!(brain.target, None);
    assert_eq!(arena.damage(1).await.3[&arena.characters[0]], 1);

    arena.command(Command::Protect(runner, false)).await;
    arena.strike(0, 1).await;
    assert_eq!(arena.brain(1).await.target, Some(runner));
    assert!(!arena.brain(1).await.returning);
    arena.bots[0]
        .0
        .move_input(input([14.4, 0.0, 10.0], 0, MoveMode::Walk, None))
        .unwrap();
    arena.messages(0).await;
    arena.advance(2).await;
    let change = timeout(WAIT, async {
        loop {
            if let ServerMessage::ZoneChange(change) = arena.bots[0].0.recv().await.unwrap() {
                break change;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(change.zone, 2);
    assert_eq!(arena.brain(1).await.target, None);
    assert_eq!(arena.damage(1).await.3[&arena.characters[0]], 2);
    arena.bots[0].0.zone_ready(2).await.unwrap();
    arena.stop().await;
}

#[tokio::test]
async fn t_wld_18_seeded_wander_and_chase_replay_message_stream() {
    async fn replay() -> Vec<Vec<(u16, Vec<u8>)>> {
        let mut arena = Arena::start(Fixture {
            npcs: "chase_gap = 0.0\n",
            templates: "[[row]]\nid = 1\nnation = 2\nrun_speed = 1.0\n[[row]]\nid = 2\nwalk_speed = 5.0\n",
            combat: &format!("{AGGRO}[[row]]\nid = 2\nidle_time = 0.1\n"),
            spawns: &format!("{AT_TEN}{}", WANDER.replace("template = 1", "template = 2")),
            ..Default::default()
        }, &[player("Runner", 4.0, 10.0), Player { gm: true, ..player("Watcher", 7.0, 7.0) }]).await;
        let (chaser, wanderer) = (arena.npcs[&1], arena.npcs[&2]);
        let mut ran = false;
        let mut wandered = false;
        let mut streams = vec![Vec::new(), Vec::new()];
        for step in 0..12 {
            arena.bots[0]
                .0
                .move_input(input(
                    [4.0 + 0.2 * f32::from(step), 0.0, 10.0],
                    step,
                    MoveMode::Walk,
                    None,
                ))
                .unwrap();
            let before = arena.messages(0).await;
            streams[0].extend(
                before
                    .into_iter()
                    .filter(|msg| !is_server_clock(msg))
                    .map(|msg| (msg.id(), msg.encode(0).unwrap())),
            );
            arena.advance(4).await;
            for (index, stream) in streams.iter_mut().enumerate() {
                for msg in arena
                    .messages(index)
                    .await
                    .into_iter()
                    .filter(|msg| !is_server_clock(msg))
                {
                    if let ServerMessage::EntityMove(movement) = &msg {
                        ran |= movement.id == chaser && movement.mode == MoveMode::Run;
                        wandered |= movement.id == wanderer;
                    }
                    assert!(!matches!(msg, ServerMessage::MoveCorrection(_)));
                    stream.push((msg.id(), msg.encode(0).unwrap()));
                }
            }
        }
        assert!(ran && wandered);
        arena.stop().await;
        streams
    }
    assert_eq!(replay().await, replay().await);
}

#[tokio::test]
#[ignore = "T-WLD-18 budget: reference hardware"]
async fn t_wld_18_tick_budget_with_five_thousand_npcs_and_a_hundred_moving_players() {
    let names: Vec<_> = (0..100).map(|i| format!("Runner{i:03}")).collect();
    let mut players = Vec::new();
    let mut spawns = String::new();
    for (i, name) in names.iter().enumerate() {
        let (x, z) = (4.0 + 8.0 * (i % 10) as f32, 4.0 + 8.0 * (i / 10) as f32);
        players.push(player(name, x, z));
        writeln!(
            spawns,
            "[[spawn]]\ntemplate = 1\ncount = 50\nposition = [{:.1}, 0.0, {z:.1}]\nmove = 'wander'",
            x + 2.0
        )
        .unwrap();
    }
    let mut arena = Arena::start(Fixture {
        interest: "region_size = 8.0\nradius = 1\n",
        npcs: "step_time = 0.1\nactivity_region = 8.0\nactivity_refresh = 1.0\nsearch_scope = 'region_block'\nchase_gap = 0.0\n",
        wander: "player_radius = 16.0\noffset_min = 0.5\noffset_max = 1.0\n",
        combat: "[[row]]\nid = 1\nattack_range = 0.5\nsearch_range = 6.0\naggression = 'aggressive'\nidle_time = 0.1\n",
        spawns: &spawns,
        ..Default::default()
    }, &players).await;
    let mut worst = Duration::ZERO;
    let mut mean = Duration::ZERO;
    for step in 0..20 {
        for ((bot, _), player) in arena.bots.iter().zip(&players) {
            let [x, y, z] = player.pos;
            let offset = if step % 2 == 0 { 0.2 } else { 0.0 };
            bot.move_input(input([x + offset, y, z], step, MoveMode::Walk, None))
                .unwrap();
        }
        for i in 0..players.len() {
            arena.messages(i).await;
        }
        let (sample_worst, sample_mean) = arena.advance(2).await;
        worst = worst.max(sample_worst);
        mean += sample_mean;
    }
    for i in 0..players.len() {
        arena.messages(i).await;
    }
    println!(
        "T-WLD-18: 5,000 NPCs, 100 moving players, 40 ticks, mean {:?}, worst {:?}, budget 50 ms",
        mean / 20,
        worst
    );
    arena.stop().await;
    assert!(
        worst <= Duration::from_millis(50),
        "reference-hardware tick budget exceeded"
    );
}

#[tokio::test]
async fn t_wld_17_gm_teleport_breaks_an_existing_target_without_forgoing_damage_credit() {
    let mut arena = Arena::start(
        Fixture {
            npcs: "ignore_gm = false\n",
            spawns: AT_TEN,
            ..Default::default()
        },
        &[Player {
            gm: true,
            ..player("Operator", 6.0, 10.0)
        }],
    )
    .await;
    let id = arena.bots[0].1;
    arena.strike(0, 1).await;
    assert_eq!(arena.brain(1).await.target, Some(id));
    arena.bots[0].0.gm_command("goto 1 12 10").unwrap();
    timeout(WAIT, async {
        let mut relocated = false;
        let mut accepted = false;
        while !(accepted && relocated) {
            match arena.bots[0].0.recv().await.unwrap() {
                ServerMessage::Teleport(p) => {
                    assert_eq!(p.position, [12.0, 0.0, 10.0]);
                    relocated = true;
                }
                ServerMessage::GmResult(result) => {
                    assert!(result.ok, "{result:?}");
                    accepted = true;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let brain = arena.brain(1).await;
    assert!(brain.returning);
    assert_eq!(brain.target, None);
    assert_eq!(arena.damage(1).await.3[&arena.characters[0]], 1);
    arena.stop().await;
}
