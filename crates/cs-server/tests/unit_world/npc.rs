//! NPC behaviour: defaults, states, paths, confinement, walkability, search and being struck
//! (specs/43 §3 and §6.1 to §6.6).

use cs_bot::proto::{ClientMessage, EntityKind, Interact};
use cs_formats::walk::{Flags, WalkGrid};

use super::*;

/// Every strike hits for 1 hp; `retarget` keeps on an even hp and switches on an odd one.
const AI_RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 1, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    retarget = function(npc, target, striker, rng)
        assert(npc.template.id > 0 and target.id ~= striker.id and rng:real() < 1)
        return if npc.hp % 2 == 0 then "keep" else "switch"
    end,
}
"#;

/// The profile of the behaviour tests: 16 m interest regions, no regeneration in a test's
/// time, wandering without a player nearby, and strikes on any nation.
pub(super) fn ai() -> Content {
    Content::new()
        .part("interest", "region_size = 16.0\nradius = 1\n")
        .part("combat", "protect_own_nation = false\n")
        .part("regen", "interval = 600.0\n")
        .part("wander", "player_radius = 0.0\n")
        .rules(AI_RULES)
}

pub(super) fn grid(width: u32, depth: u32, blocked: &[(u32, u32)]) -> WalkGrid {
    let mut cells = vec![1; (width * depth) as usize];
    for &(i, j) in blocked {
        cells[(j * width + i) as usize] = 0;
    }
    WalkGrid::new([0.0, 0.0], 1.0, width, depth, Flags::default(), cells).unwrap()
}

/// WLD-021: with the default parameters an NPC wanders within its radius, chases an enemy,
/// returns home and heals past its leash, attacks in reach, dies and respawns.
#[tokio::test]
async fn wld_021_default_npc_wanders_chases_returns_heals_attacks_dies_and_respawns() {
    let _timed = Timed::start("wld_021");
    let content = ai()
        .part("npc", "chase_gap = 0.0\ncorpse_time = 0.0\n")
        .part(
            "wander",
            "direction = 'quadrant'\noffset_min = 3.0\noffset_max = 3.0\nmax_from_home = 5.0\ncut_to = 4.0\n",
        )
        .templates(&rows(&[
            (1, "nation = 2\nrun_speed = 2.0"),
            (2, "walk_speed = 12.0"),
        ]))
        .combat(&rows(&[
            (1, "mp_max = 10\nchase_range = 5.0"),
            (2, "idle_time = 0.1"),
        ]))
        .zone(
            "
[[spawn]]
template = 1
position = [10.0, 0.0, 10.0]
heading = 0.0
respawn = 1.0

[[spawn]]
template = 2
position = [4.5, 0.0, 4.5]
heading = 0.0
move = 'wander'
",
        );
    let mut arena = Arena::start(content, &[player("Runner", 4.0, 10.0)]).await;
    let (chaser, wanderer, runner) = (arena.npcs[&1], arena.npcs[&2], arena.ids[0]);

    // Struck from 6 m, it chases: one 3 m run step every 1.5 s.
    arena.strike(0, 1).await;
    assert_eq!(arena.brain(1).await.state, "tracing");
    arena.tick(2).await;
    assert_eq!(arena.brain(1).await.position, [7.0, 0.0, 10.0]);
    // The next step would pass its 5 m chase range: it gives up and walks home.
    arena.tick(30).await;
    let brain = arena.brain(1).await;
    assert!(brain.returning);
    assert_eq!(brain.target, None);
    arena.tick(32).await;
    let home = arena.brain(1).await;
    assert_eq!((home.position, home.state), ([10.0, 0.0, 10.0], "standing"));
    // Home again it has full hp; the strike stays in its damage list.
    assert_eq!(
        arena.vitals(1).await,
        Vitals {
            hp: 100,
            mp: 10,
            total: 1,
            list: BTreeMap::from([(arena.chars[0], 1)]),
        }
    );
    let messages = arena.messages(0).await;
    // The heal on arriving home is sent: the chaser's state goes from 99 % back to 100 %.
    let states: Vec<_> = messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::EntityState(state) if state.id == chaser => Some(state.hp_pct),
            _ => None,
        })
        .collect();
    assert_eq!(states, [99, 100]);
    let moves = |entity| {
        messages.iter().filter_map(move |message| match message {
            ServerMessage::EntityMove(movement) if movement.id == entity => Some(movement),
            _ => None,
        })
    };
    assert_eq!(
        moves(chaser).map(|m| (m.tick, m.mode)).collect::<Vec<_>>(),
        [
            (2, MoveMode::Run),
            (32, MoveMode::Stop),
            (34, MoveMode::Walk),
            (64, MoveMode::Stop)
        ]
    );
    // The idle one wandered meanwhile, never more than `max_from_home` from its home.
    let wandered: Vec<_> = moves(wanderer).collect();
    assert!(!wandered.is_empty());
    assert!(wandered.iter().all(|m| {
        let [x, _, z] = m.position;
        (x - 4.5).hypot(z - 4.5) <= 5.0
    }));

    // An enemy in reach is attacked.
    arena
        .harness
        .server()
        .place_character_for_test(arena.chars[0], 1, [9.0, 0.0, 10.0], 0.0)
        .await
        .unwrap();
    arena.strike(0, 1).await;
    assert_eq!(arena.brain(1).await.state, "fighting");
    arena.tick(4).await;
    let fought = arena.messages(0).await;
    assert!(fought.iter().any(
        |message| matches!(message, ServerMessage::AttackResult(hit) if hit.attacker == chaser && hit.target == runner)
    ));

    // It dies, and comes back after its spawn's respawn time.
    arena.apply(Command::Kill(chaser)).await;
    assert_eq!(arena.brain(1).await.state, "dead");
    arena.tick(HZ).await;
    let after = arena.messages(0).await;
    assert!(
        after
            .iter()
            .any(|message| matches!(message, ServerMessage::Death(death) if death.id == chaser))
    );
    assert!(after.iter().any(
        |message| matches!(message, ServerMessage::EntitySpawn(spawn) if spawn.id == chaser && spawn.hp_pct == 100)
    ));
    assert_eq!(arena.brain(1).await.state, "standing");
    arena.stop().await;
}

/// WLD-022: `aggression` decides whether an NPC attacks, whatever its `kind`, which only says
/// what `EntitySpawn` reports; a `peaceful` one never attacks; `Interact` with a template that
/// has no talk, menu, shop or service is answered with its talk action.
#[tokio::test]
async fn wld_022_aggression_not_kind_decides_attacks_and_interact_answers_the_talk_action() {
    let _timed = Timed::start("wld_022");
    let content = ai()
        .part("npc", "talk_action = 31\n")
        .templates(&rows(&[
            (1, "kind = 'npc'\nnation = 2\nrun_speed = 0.0"),
            (2, "run_speed = 0.0"),
        ]))
        .combat(&rows(&[
            (
                1,
                "aggression = 'aggressive'\nsearch_range = 4.0\nattack_interval = 0.5",
            ),
            (
                2,
                "aggression = 'peaceful'\nsearch_range = 4.0\nattack_interval = 0.5",
            ),
        ]))
        .zone(&spawns(&[(1, 10.0, 10.0), (2, 20.0, 10.0)]));
    let mut arena = Arena::start(
        content,
        &[player("Visitor", 11.0, 10.0), player("Hunter", 21.0, 10.0)],
    )
    .await;
    let (townsman, beast) = (arena.npcs[&1], arena.npcs[&2]);
    let kind = |arena: &Arena, id| {
        arena.entries[1]
            .npcs()
            .find(|npc| npc.id == id)
            .map(|npc| npc.kind)
    };
    assert_eq!(kind(&arena, townsman), Some(EntityKind::Npc));
    assert_eq!(kind(&arena, beast), Some(EntityKind::Monster));

    // The peaceful monster is struck and has its striker beside it for two seconds.
    arena.strike(1, 2).await;
    arena.tick(2 * HZ).await;
    let attackers: Vec<_> = arena
        .messages(1)
        .await
        .into_iter()
        .filter_map(|message| match message {
            ServerMessage::AttackResult(hit) if hit.attacker != arena.ids[1] => Some(hit.attacker),
            _ => None,
        })
        .collect();
    // Only the aggressive `npc` template attacked, and its target is the player beside it.
    assert!(!attackers.is_empty());
    assert!(
        attackers.iter().all(|&attacker| attacker == townsman),
        "{attackers:?}"
    );
    assert_eq!(arena.brain(1).await.target, Some(arena.ids[0]));

    arena.bots[1]
        .send(ClientMessage::Interact(Interact { target: beast }))
        .unwrap();
    let talk = arena
        .wait(1, |message| match message {
            ServerMessage::EntityAction(action) => Some(action),
            _ => None,
        })
        .await;
    assert_eq!((talk.id, talk.action, talk.target), (beast, 31, None));
    arena.stop().await;
}

/// WLD-024: NPC decisions draw only from the zone's seeded random source, so two runs with one
/// seed and the same inputs send the same messages, and another seed sends others.
#[tokio::test]
async fn wld_024_same_seed_and_inputs_replay_the_same_messages_and_another_seed_differs() {
    let _timed = Timed::start("wld_024");
    async fn run(seed: u64) -> Vec<Vec<(u16, Vec<u8>)>> {
        let content = ai()
            .part("npc", "chase_gap = 0.0\n")
            .templates(&rows(&[
                (1, "nation = 2\nrun_speed = 1.0"),
                (2, "walk_speed = 5.0"),
            ]))
            .combat(&rows(&[
                (
                    1,
                    "search_range = 16.0\nchase_range = 5.0\naggression = 'aggressive'",
                ),
                (2, "idle_time = 0.1"),
            ]))
            .zone(
                "
[[spawn]]
template = 1
position = [10.0, 0.0, 10.0]
heading = 0.0

[[spawn]]
template = 2
area = { circle = [4.5, 4.5, 1.0] }
heading = 'random'
move = 'wander'
",
            );
        let players = [player("Runner", 4.0, 10.0), player("Watcher", 7.0, 7.0).gm()];
        let mut arena = Arena::start_with(content, &players, |config| {
            config.worlds[0].simulation_seed = Some(seed);
        })
        .await;
        let (chaser, wanderer) = (arena.npcs[&1], arena.npcs[&2]);
        let mut streams = vec![Vec::new(), Vec::new()];
        let (mut ran, mut wandered) = (false, false);
        for step in 0..6 {
            let x = 4.0 + 0.2 * f32::from(step);
            let before = arena.walk(0, [x, 0.0, 10.0], step, MoveMode::Walk).await;
            streams[0].extend(before.iter().map(|m| (m.id(), m.encode(0).unwrap())));
            arena.tick(4).await;
            for (index, stream) in streams.iter_mut().enumerate() {
                for message in arena.messages(index).await {
                    if let ServerMessage::EntityMove(movement) = &message {
                        ran |= movement.id == chaser && movement.mode == MoveMode::Run;
                        wandered |= movement.id == wanderer;
                    }
                    stream.push((message.id(), message.encode(0).unwrap()));
                }
            }
        }
        assert!(ran && wandered);
        arena.stop().await;
        streams
    }
    let first = run(9684).await;
    assert_eq!(first, run(9684).await);
    assert_ne!(first, run(9685).await);
}

/// WLD-051: with activity regions on, a standing NPC that is not a guard searches only once
/// its square is flagged as holding a player, which happens at the next refresh.
#[tokio::test]
async fn wld_051_activity_squares_gate_standing_searches_until_refresh_except_for_guards() {
    let _timed = Timed::start("wld_051");
    let content = ai()
        .part("npc", "activity_region = 8.0\nactivity_refresh = 1.0\n")
        .templates(&rows(&[(1, "nation = 2"), (2, "nation = 3\nrun_speed = 0.0")]))
        .combat(&rows(&[
            (1, "search_range = 16.0\nchase_range = 5.0\naggression = 'aggressive'"),
            (
                2,
                "search_range = 16.0\naggression = 'aggressive'\nattack_range = 0.0\nflags = ['guard', 'ignore_players']",
            ),
        ]))
        .zone(&spawns(&[(1, 10.0, 10.0), (2, 10.0, 11.0)]));
    // The NPCs stand in square (1, 1). One player is in square (0, 1), the other shares theirs.
    let arena = Arena::start(
        content,
        &[player("Outside", 7.5, 10.0), player("Inside", 13.0, 10.0)],
    )
    .await;
    arena.tick(2).await;
    // The flags were computed when the zone started, with nobody in it.
    assert_eq!(arena.brain(1).await.target, None);
    assert_eq!(arena.brain(2).await.target, Some(arena.npcs[&1]));
    // After the refresh at 1 s the square has players and the search runs: the nearest player.
    arena.tick(18).await;
    assert_eq!(arena.brain(1).await.target, Some(arena.ids[0]));
    arena.stop().await;
}

/// WLD-052: the states and delays of the table: `standing` and `moving` along a path with the
/// idle and step delays, a search find to `attacking` at once, then `fighting` in reach or
/// `tracing` out of it, and `fainting` back to `standing`.
#[tokio::test]
async fn wld_052_states_follow_the_table_with_idle_and_step_delays() {
    let _timed = Timed::start("wld_052");
    let content = ai()
        .templates(&rows(&[
            (1, "nation = 2"),
            (2, "nation = 2\nrun_speed = 0.0"),
            (3, "nation = 2"),
        ]))
        .combat(&rows(&[
            (1, "idle_time = 3.0"),
            (
                2,
                "aggression = 'aggressive'\nsearch_range = 8.0\nattack_interval = 5.0",
            ),
            (3, "aggression = 'aggressive'\nsearch_range = 8.0"),
        ]))
        .zone(
            "
[[spawn]]
template = 1
position = [4.0, 0.0, 4.0]
heading = 0.0
move = 'path_loop'
path = [[13.0, 4.0], [4.0, 4.0]]

[[spawn]]
template = 2
position = [10.0, 0.0, 30.0]
heading = 0.0

[[spawn]]
template = 3
position = [30.0, 0.0, 10.0]
heading = 0.0
",
        );
    let arena = Arena::start(
        content,
        &[player("Beside", 11.0, 30.0), player("Apart", 36.0, 10.0)],
    )
    .await;

    // A search find: `attacking` with delay 0, then the reach test at the next think.
    arena.tick(2).await;
    for (template, target) in [(2, 0), (3, 1)] {
        let brain = arena.brain(template).await;
        assert_eq!(
            (brain.state, brain.target, brain.delay),
            ("attacking", Some(arena.ids[target]), 0)
        );
    }
    arena.tick(2).await;
    // In reach (1 m): `fighting`; its first act sets the delay to the attack interval.
    let near = arena.brain(2).await;
    assert_eq!(near.state, "fighting");
    arena.tick(2).await;
    assert_eq!(arena.brain(2).await.delay, 5 * HZ);
    // Out of range (6 m): `tracing`, one step every step time (1.5 s).
    let far = arena.brain(3).await;
    assert_eq!(far.state, "tracing");
    arena.tick(2).await;
    assert_eq!(arena.brain(3).await.delay, 30);
    // `fainting` ends in `standing` with delay 0, and the target is kept.
    arena.apply(Command::FaintNpc(arena.npcs[&2])).await;
    assert_eq!(arena.brain(2).await.state, "fainting");
    arena.tick(HZ).await;
    let woke = arena.brain(2).await;
    assert_eq!((woke.state, woke.delay), ("standing", 0));

    // The path walker (28 ticks have run), sampled at every think of two legs: 3 s standing, a goal chosen (still
    // idle time), then 3 m walk steps every 1.5 s and `standing` on arrival.
    let (mut x, mut action, mut state, mut delay) = (4.0, 0, "standing", 60);
    for tick in (30..=360).step_by(2) {
        arena.tick(2).await;
        let phase = tick % 180;
        if phase == 60 {
            (state, action, delay) = ("moving", tick, 60);
        } else if matches!(phase, 120 | 150 | 0) {
            x += if (tick - 1) / 180 % 2 == 0 { 3.0 } else { -3.0 };
            (state, action, delay) = if phase == 0 {
                ("standing", tick, 60)
            } else {
                ("moving", tick, 30)
            };
        }
        let brain = arena.brain(1).await;
        assert_eq!(
            (brain.state, brain.last_action, brain.delay, brain.position),
            (state, action, delay, [x, 0.0, 4.0]),
            "tick {tick}"
        );
    }
    arena.stop().await;
}

/// The chaser of the Q-1576 tests: spawned at (10, 0, 10), run steps of 2 m/s × 1.5 s = 3 m,
/// body radius 0.5 (melee reach under 3.5 m, chase point 2.5 m from the target) and attack
/// range 10. `react_fight_factor` 0 makes a struck chaser trace instead of fighting at once.
fn chaser() -> Content {
    ai().part("npc", "react_fight_factor = 0.0\n")
        .templates(&rows(&[(1, "nation = 2\nrun_speed = 2.0\nbody_radius = 0.5")]))
        .combat(&rows(&[(1, "attack_range = 10.0")]))
        .zone(&spawns(&[(1, 10.0, 10.0)]))
}

/// The `EntityMove`s of `entity` in `messages`: (tick, mode, position).
fn moves_of(messages: &[ServerMessage], entity: EntityId) -> Vec<(u64, MoveMode, [f32; 3])> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::EntityMove(movement) if movement.id == entity => {
                Some((u64::from(movement.tick), movement.mode, movement.position))
            }
            _ => None,
        })
        .collect()
}

/// WLD-052 (Q-1576): `tracing` tests reach before it steps. Struck from 6 m, the chaser runs 3 m
/// to (13, 0, 10), 3 m from its target and so in reach, but stays `tracing` for that step; at its
/// next action it goes `fighting` without a further `EntityMove`.
#[tokio::test]
async fn wld_052_tracing_tests_reach_before_its_step() {
    let _timed = Timed::start("wld_052_reach_first");
    let mut arena = Arena::start(chaser(), &[player("Target", 16.0, 10.0)]).await;
    let npc = arena.npcs[&1];
    arena.strike(0, 1).await;
    let brain = arena.brain(1).await;
    assert_eq!((brain.state, brain.delay), ("tracing", 0));
    arena.tick(2).await;
    let brain = arena.brain(1).await;
    assert_eq!(
        (brain.state, brain.delay, brain.position),
        ("tracing", 30, [13.0, 0.0, 10.0])
    );
    // One step time later: the reach test before the step finds it in reach.
    arena.tick(30).await;
    let brain = arena.brain(1).await;
    assert_eq!((brain.state, brain.position), ("fighting", [13.0, 0.0, 10.0]));
    arena.tick(4).await;
    assert_eq!(
        moves_of(&arena.messages(0).await, npc),
        [(2, MoveMode::Run, [13.0, 0.0, 10.0])]
    );
    arena.stop().await;
}

/// WLD-052 (Q-1576): a player who comes into reach of a tracing NPC during its step is fought
/// from where the NPC stands: struck from 10 m, it runs 3 m to (13, 0, 10); the player then runs
/// to (14, 0, 10), 1 m away, and at the NPC's next action it goes `fighting` with no step back to
/// a chase point and no new `EntityMove`.
#[tokio::test]
async fn wld_052_tracing_npc_in_reach_fights_without_stepping() {
    let _timed = Timed::start("wld_052_in_reach");
    let mut arena = Arena::start(chaser(), &[player("Target", 20.0, 10.0)]).await;
    let npc = arena.npcs[&1];
    arena.strike(0, 1).await;
    arena.tick(2).await;
    let brain = arena.brain(1).await;
    assert_eq!(
        (brain.state, brain.delay, brain.position),
        ("tracing", 30, [13.0, 0.0, 10.0])
    );
    // During the NPC's step the player runs to (14, 0, 10), within WLD-010's bound (4.5 m/s).
    let mut seen = Vec::new();
    for (seq, x) in [(1, 19.5), (2, 18.0), (3, 16.5), (4, 15.0), (5, 14.0)] {
        seen.extend(arena.walk(0, [x, 0.0, 10.0], seq, MoveMode::Run).await);
        arena.tick(6).await;
    }
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::MoveCorrection(_)))
    );
    let brain = arena.brain(1).await;
    assert_eq!((brain.state, brain.position), ("fighting", [13.0, 0.0, 10.0]));
    arena.tick(4).await;
    seen.extend(arena.messages(0).await);
    assert_eq!(moves_of(&seen, npc), [(2, MoveMode::Run, [13.0, 0.0, 10.0])]);
    arena.stop().await;
}

/// WLD-055: a path NPC heads for its path points in order in a straight line with no
/// walkability test; `path_loop` goes on with the first point, `path_once` stands for good.
#[tokio::test]
async fn wld_055_path_loop_repeats_and_path_once_stops_walking_straight_over_blocked_cells() {
    let _timed = Timed::start("wld_055");
    let content = ai()
        .grid(grid(20, 10, &[(6, 6), (7, 7), (16, 6)]))
        .templates(&rows(&[
            (1, "nation = 2\nwalk_speed = 12.0"),
            (2, "nation = 2\nwalk_speed = 12.0"),
        ]))
        .combat(&rows(&[(1, "idle_time = 0.1"), (2, "idle_time = 0.1")]))
        .zone(
            "
[[spawn]]
template = 1
position = [4.5, 0.0, 4.5]
heading = 0.0
move = 'path_loop'
path = [[7.5, 7.5], [4.5, 4.5]]

[[spawn]]
template = 2
position = [14.5, 0.0, 4.5]
heading = 0.0
move = 'path_once'
path = [[17.5, 7.5], [14.5, 4.5]]
",
        );
    let mut arena = Arena::start(content, &[player("Observer", 8.0, 8.0)]).await;
    arena.tick(16).await;
    let messages = arena.messages(0).await;
    let points = |entity| -> Vec<[f32; 3]> {
        messages
            .iter()
            .filter_map(|message| match message {
                ServerMessage::EntityMove(movement) if movement.id == entity => Some(movement.position),
                _ => None,
            })
            .collect()
    };
    // Each leg is one 4.2 m step straight to the point, through the blocked cells on its line.
    let (far, home) = ([7.5, 0.0, 7.5], [4.5, 0.0, 4.5]);
    assert_eq!(points(arena.npcs[&1]), [far, home, far, home]);
    assert_eq!(points(arena.npcs[&2]), [[17.5, 0.0, 7.5], [14.5, 0.0, 4.5]]);
    let done = arena.brain(2).await;
    assert_eq!((done.state, done.position), ("standing", [14.5, 0.0, 4.5]));
    arena.stop().await;
}

/// WLD-057: an NPC never leaves its `confine`: a straight step is cut at the rectangle's
/// edge, a wander goal outside it is refused, and a chase stops at it.
#[tokio::test]
async fn wld_057_confine_cuts_steps_at_its_edge_and_refuses_wander_goals_outside() {
    let _timed = Timed::start("wld_057");
    let fast = "nation = 2\nwalk_speed = 12.0\nrun_speed = 12.0";
    let content = ai()
        .part(
            "wander",
            "player_radius = 0.0\ndirection = 'quadrant'\nquadrant = [1, 1]\noffset_min = 3.0\noffset_max = 3.0\n",
        )
        .templates(&rows(&[(1, fast), (2, fast), (3, fast), (4, fast)]))
        .combat(&rows(&[
            (1, "idle_time = 0.1"),
            (2, "idle_time = 0.1"),
            (3, "idle_time = 0.1"),
            (4, ""),
        ]))
        .zone(
            "
[[spawn]]
template = 1
position = [4.5, 0.0, 4.5]
heading = 0.0
move = 'path_once'
path = [[7.5, 7.5]]
confine = [2.0, 0.5, 6.0, 8.0]

[[spawn]]
template = 2
position = [14.5, 0.0, 4.5]
heading = 0.0
move = 'wander'
confine = [13.0, 3.0, 16.0, 6.0]

[[spawn]]
template = 3
position = [24.5, 0.0, 4.5]
heading = 0.0
move = 'wander'
confine = [23.0, 3.0, 28.0, 8.0]

[[spawn]]
template = 4
position = [10.0, 0.0, 20.0]
heading = 0.0
confine = [8.0, 18.0, 12.0, 22.0]
",
        );
    let arena = Arena::start(content, &[player("Observer", 16.0, 20.0)]).await;
    // An order to chase a player 6 m away, 4 m beyond the rectangle, with a long leash.
    arena
        .apply(Command::OrderNpc {
            npc: arena.npcs[&4],
            target: arena.ids[0],
            leash: 40.0,
        })
        .await;
    // Two thinks at the 0.1 s idle time: a goal is chosen, then one step is taken.
    arena.tick(4).await;
    // The path step toward (7.5, 7.5) stops where it meets the edge x = 6.
    assert_eq!(arena.brain(1).await.position, [6.0, 0.0, 6.0]);
    // The goal (17.5, 7.5) is outside the rectangle: no wander.
    let refused = arena.brain(2).await;
    assert_eq!((refused.state, refused.position), ("standing", [14.5, 0.0, 4.5]));
    // The same wander inside a rectangle that holds its goal is walked.
    assert_eq!(arena.brain(3).await.position, [27.5, 0.0, 7.5]);
    // The chaser gave up its target outside the rectangle without leaving it.
    let kept = arena.brain(4).await;
    assert_eq!((kept.target, kept.position), (None, [10.0, 0.0, 20.0]));
    arena.stop().await;
}

/// WLD-054: only a `wander` spawn wanders: a spawn with the default `move = stand` stays at its
/// place while a `wander` one beside it, under the same settings, walks. Its goal, +3 m on both
/// axes, lies exactly `wander.max_goal` away, which is not farther than it, and exactly
/// `wander.max_from_home` from home, which is not farther either, so step 3 does not cut it.
#[tokio::test]
async fn wld_054_a_standing_spawn_never_wanders() {
    let _timed = Timed::start("wld_054_stand");
    let fast = "nation = 2\nwalk_speed = 12.0";
    let content = ai()
        .part(
            "wander",
            "player_radius = 0.0\ndirection = 'quadrant'\nquadrant = [1, 1]\noffset_min = 3.0\noffset_max = 3.0\n\
             max_goal = 4.242640687119285\nmax_from_home = 4.242640687119285\ncut_to = 1.0\n",
        )
        .templates(&rows(&[(1, fast), (2, fast)]))
        .combat(&rows(&[(1, "idle_time = 0.1"), (2, "idle_time = 0.1")]))
        .zone(&format!(
            "{}move = 'wander'\n{}",
            spawns(&[(1, 4.5, 4.5)]),
            spawns(&[(2, 14.5, 4.5)])
        ));
    let arena = Arena::start(content, &[player("Observer", 30.0, 30.0)]).await;
    // Two thinks at the 0.1 s idle time: a goal is chosen, then the one step reaches it.
    arena.tick(4).await;
    assert_eq!(arena.brain(1).await.position, [7.5, 0.0, 7.5]);
    arena.tick(4 * HZ).await;
    let stayed = arena.brain(2).await;
    assert_eq!((stayed.state, stayed.position), ("standing", [14.5, 0.0, 4.5]));
    arena.stop().await;
}

/// WLD-054: a wander starts only without a target: a `wander` NPC that keeps its striker as
/// its target through a faint stays where it stands.
#[tokio::test]
async fn wld_054_an_npc_holding_a_target_does_not_wander() {
    let _timed = Timed::start("wld_054_target");
    let content = ai()
        .part(
            "wander",
            "player_radius = 0.0\ndirection = 'quadrant'\nquadrant = [1, 1]\noffset_min = 3.0\noffset_max = 3.0\n",
        )
        .templates(&rows(&[(1, "nation = 2\nwalk_speed = 12.0\nrun_speed = 0.0")]))
        .combat(&rows(&[(1, "idle_time = 0.1")]))
        .zone(&format!("{}move = 'wander'\n", spawns(&[(1, 4.5, 4.5)])));
    let arena = Arena::start(content, &[player("Striker", 5.5, 4.5)]).await;
    arena.strike(0, 1).await;
    arena.apply(Command::FaintNpc(arena.npcs[&1])).await;
    arena.tick(HZ).await;
    let woke = arena.brain(1).await;
    assert_eq!((woke.state, woke.target), ("standing", Some(arena.ids[0])));
    arena.tick(4 * HZ).await;
    let held = arena.brain(1).await;
    assert_eq!(
        (held.target, held.position),
        (Some(arena.ids[0]), [4.5, 0.0, 4.5])
    );
    arena.stop().await;
}

/// REF-020A (Q-1731): a held NPC (a replay placement's `hold`) keeps its place: it does not
/// think, so a `wander` spawn that walks within two thinks when free stands where the hold put it.
#[tokio::test]
async fn ref_020a_a_held_npc_does_not_think() {
    let _timed = Timed::start("ref_020a_held");
    let content = ai()
        .part(
            "wander",
            "player_radius = 0.0\ndirection = 'quadrant'\nquadrant = [1, 1]\noffset_min = 3.0\noffset_max = 3.0\n",
        )
        .templates(&rows(&[(1, "nation = 2\nwalk_speed = 12.0")]))
        .combat(&rows(&[(1, "idle_time = 0.1")]))
        .zone(&format!("{}move = 'wander'\n", spawns(&[(1, 4.5, 4.5)])));
    let arena = Arena::start(content, &[player("Observer", 30.0, 30.0)]).await;
    arena
        .apply(Command::StepNpc {
            npc: arena.npcs[&1],
            to: [5.5, 0.0, 4.5],
            speed: None,
        })
        .await;
    arena.tick(4 * HZ).await;
    let held = arena.brain(1).await;
    assert_eq!((held.state, held.position), ("standing", [5.5, 0.0, 4.5]));
    arena.stop().await;
}

/// REF-020A: `kill_npc_for_test` credits the NPC's remaining hit points to the killer, as its
/// last hit would, and a held NPC it kills stays a corpse past the corpse time until released.
#[tokio::test]
async fn ref_020a_a_replay_kill_credits_the_killer_and_a_held_corpse_waits_for_release() {
    let _timed = Timed::start("ref_020a_replay_kill");
    let content = ai()
        .part("npc", "corpse_time = 0.25\n")
        .templates(&rows(&[(1, "nation = 2"), (2, "nation = 2\ntype = 5")]))
        .combat(&rows(&[(1, "hp_max = 9\naggression = 'peaceful'"), (2, "")]))
        .zone("");
    let arena = Arena::start(content, &[player("Hunter", 4.0, 4.0)]).await;
    let server = arena.harness.server();
    let npc = server
        .spawn_npc_for_test(WORLD, 1, 1, [5.0, 0.0, 4.0], 0.0, true)
        .await
        .unwrap();
    server
        .kill_npc_for_test(WORLD, 1, npc, Some(arena.chars[0]))
        .await
        .unwrap();
    let vitals = arena.vitals_of(npc).await;
    assert_eq!(
        (vitals.hp, vitals.total, vitals.list),
        (0, 9, BTreeMap::from([(arena.chars[0], 9)]))
    );
    // Five times the corpse time later the held corpse is still there; released, it goes.
    arena.tick(HZ * 5 / 4).await;
    assert_eq!(arena.brain_of(npc).await.state, "dead");
    server.release_npc_for_test(WORLD, 1, npc).await.unwrap();
    arena.tick(1).await;
    assert!(arena.command(Command::Inspect(npc)).await.is_none());

    // A typed spawn takes a type some template has, and one none has (Q-1751).
    for npc_type in [5, 6] {
        assert!(
            server
                .spawn_npc_typed_for_test(WORLD, 1, 1, [5.0, 0.0, 4.0], 0.0, true, npc_type)
                .await
                .is_ok()
        );
    }
    arena.stop().await;
}

/// WLD-054 step 4 with `wander.route = outside_area` (Q-1458, WLD-057, TER-033). Quadrant wanders of
/// +3 m on both axes from (4.5, 4.5) aim at (7.5, 7.5), 4.243 m away; that cell and (6.5, 6.5) are
/// blocked, so a tested and routed wander has no way there and the NPC stays.
/// - A start inside the area (the confine [3, 3, 6, 6]) walks straight only to a goal within the
///   confine, so this goal, outside it, is refused although the terrain holds it.
/// - From outside the area a goal farther than one walk step (`walk_speed` × `npc.step_time`) is
///   tested: at 3 m/s over 1.5 s the 4.5 m step reaches the goal, so it walks straight there.
/// - A goal exactly one walk step away is not farther than it: 1 m/s over a step time of 4.243 s.
#[tokio::test]
async fn wld_054_q_1458_straight_wanders_keep_the_confine_and_a_step_reach_is_not_tested() {
    let _timed = Timed::start("wld_054_q_1458");
    let wander = "player_radius = 0.0\ndirection = 'quadrant'\nquadrant = [1, 1]\noffset_min = 3.0\n\
                  offset_max = 3.0\nroute = 'outside_area'\n";
    let rect = |corner: f32| {
        format!(
            "[[spawn]]\ntemplate = 1\narea = {{ rect = [{corner:?}, {corner:?}, {corner:?}, {corner:?}] }}\n\
             heading = 0.0\nmove = 'wander'\n"
        )
    };
    let confined = format!("{}confine = [3.0, 3.0, 6.0, 6.0]\n", rect(4.5));
    let elsewhere = rect(1.5);
    let cases = [
        (
            confined.as_str(),
            "walk_speed = 12.0",
            "step_time = 1.5",
            [4.5, 4.5],
        ),
        (
            elsewhere.as_str(),
            "walk_speed = 3.0",
            "step_time = 1.5",
            [7.5, 7.5],
        ),
        (
            elsewhere.as_str(),
            "walk_speed = 1.0",
            "step_time = 4.242640687119285",
            [7.5, 7.5],
        ),
    ];
    for (spawn, speed, step_time, expected) in cases {
        let content = ai()
            .grid(grid(10, 10, &[(7, 7), (6, 6)]))
            .part("npc", step_time)
            .part("wander", wander)
            .templates(&rows(&[(1, &format!("nation = 2\n{speed}"))]))
            .combat(&rows(&[(1, "idle_time = 0.1")]))
            .zone(spawn);
        let arena = Arena::start(content, &[player("Observer", 8.0, 8.0)]).await;
        arena
            .apply(Command::MoveNpc(arena.npcs[&1], [4.5, 0.0, 4.5]))
            .await;
        // Two thinks at the 0.1 s idle time: a goal is chosen, then one step reaches it.
        arena.tick(4).await;
        let [x, _, z] = arena.brain(1).await.position;
        assert_eq!([x, z], expected, "{spawn} {speed} {step_time}");
        arena.stop().await;
    }
}

/// WLD-054 step 2 with `quadrant`: on each axis the sign of `wander.quadrant` times a whole
/// number drawn in `offset_min` … `offset_max`, here 1 to 2 m to +x and -z.
#[tokio::test]
async fn wld_054_quadrant_wanders_draw_whole_offsets_with_the_quadrant_signs() {
    let _timed = Timed::start("wld_054_quadrant");
    let content = ai()
        .part(
            "wander",
            "player_radius = 0.0\ndirection = 'quadrant'\nquadrant = [1, -1]\noffset_min = 1.0\n\
             offset_max = 2.0\nreturn_every = 0\nmax_from_home = 1000.0\n",
        )
        .templates(&rows(&[(1, "nation = 2\nwalk_speed = 12.0")]))
        .combat(&rows(&[(1, "idle_time = 0.1")]))
        .zone(&format!("{}move = 'wander'\n", spawns(&[(1, 30.0, 30.0)])));
    let arena = Arena::start(content, &[player("Observer", 30.0, 30.0).gm()]).await;
    let mut last = arena.brain(1).await.position;
    let mut steps = Vec::new();
    for _ in 0..200 {
        if steps.len() == 8 {
            break;
        }
        arena.tick(1).await;
        let now = arena.brain(1).await.position;
        if now != last {
            steps.push([now[0] - last[0], now[2] - last[2]]);
            last = now;
        }
    }
    assert_eq!(steps.len(), 8);
    assert!(
        steps
            .iter()
            .all(|&[dx, dz]| [1.0, 2.0].contains(&dx) && [-1.0, -2.0].contains(&dz)),
        "{steps:?}"
    );
    let drawn: Vec<f32> = steps.iter().flat_map(|&[dx, dz]| [dx, -dz]).collect();
    assert!(drawn.contains(&1.0) && drawn.contains(&2.0), "{steps:?}");
    arena.stop().await;
}

/// WLD-052 with WLD-058: an attacking `grid_chase` NPC whose route to its target exists starts
/// tracing it and keeps the target; only a failed route ends the chase.
#[tokio::test]
async fn wld_052_058_a_grid_chase_with_a_route_traces_its_target() {
    let _timed = Timed::start("wld_052_grid_chase");
    let content = ai()
        .grid(grid(10, 10, &[]))
        .part("npc", "chase_gap = 0.0\n")
        .templates(&rows(&[(1, "nation = 2\nrun_speed = 2.0")]))
        .combat(&rows(&[(1, "flags = ['grid_chase']")]))
        .zone(&spawns(&[(1, 2.5, 4.5)]));
    let arena = Arena::start(content, &[player("Target", 8.5, 4.5)]).await;
    arena
        .apply(Command::OrderNpc {
            npc: arena.npcs[&1],
            target: arena.ids[0],
            leash: 16.0,
        })
        .await;
    arena.tick(2).await;
    let chasing = arena.brain(1).await;
    assert_eq!((chasing.state, chasing.target), ("tracing", Some(arena.ids[0])));
    arena.stop().await;
}

/// WLD-002 with WLD-053: an NPC's step carries it between interest regions, so a player it
/// walks toward gets its `EntitySpawn` when it enters the player's area, and not before.
#[tokio::test]
async fn wld_002_053_an_npc_stepping_into_a_players_area_is_spawned_to_it() {
    let _timed = Timed::start("wld_002_step");
    let content = ai()
        .templates(&rows(&[(1, "nation = 2\nwalk_speed = 12.0")]))
        .combat(&rows(&[(1, "idle_time = 0.1")]))
        .zone(&format!(
            "{}move = 'path_once'\npath = [[40.0, 4.0]]\n",
            spawns(&[(1, 20.0, 4.0)])
        ));
    // 16 m regions with radius 1: the walker starts in region 1, two away from the player's
    // region 3; its steps end at x = 38 and 40, in region 2.
    let mut arena = Arena::start(content, &[player("Watcher", 60.0, 4.0)]).await;
    let walker = arena.npc(1).await;
    let spawned = |messages: &[ServerMessage]| {
        messages
            .iter()
            .any(|message| matches!(message, ServerMessage::EntitySpawn(spawn) if spawn.id == walker))
    };
    assert!(!spawned(&arena.messages(0).await));
    arena.tick(2 * HZ).await;
    assert_eq!(arena.brain(1).await.position[0], 40.0);
    assert!(spawned(&arena.messages(0).await));
    arena.stop().await;
}

/// WLD-054 step 2: a `random` wander goes a distance drawn in [`offset_min`, `offset_max`], here
/// 2 to 5 m, in a direction drawn over the whole circle.
#[tokio::test]
async fn wld_054_random_wanders_draw_the_distance_in_range_and_any_direction() {
    let _timed = Timed::start("wld_054_random");
    let content = ai()
        .part(
            "wander",
            "player_radius = 0.0\noffset_min = 2.0\noffset_max = 5.0\nreturn_every = 0\n",
        )
        .templates(&rows(&[(1, "nation = 2\nwalk_speed = 12.0")]))
        .combat(&rows(&[(1, "idle_time = 0.1")]))
        .zone(&format!("{}move = 'wander'\n", spawns(&[(1, 30.0, 30.0)])));
    let arena = Arena::start(content, &[player("Observer", 30.0, 30.0).gm()]).await;
    // Each wander arrives in its one 18 m step, so every change of position is one wander.
    let mut last = arena.brain(1).await.position;
    let mut steps = Vec::new();
    for _ in 0..600 {
        if steps.len() == 30 {
            break;
        }
        arena.tick(1).await;
        let now = arena.brain(1).await.position;
        if now != last {
            steps.push([now[0] - last[0], now[2] - last[2]]);
            last = now;
        }
    }
    assert_eq!(steps.len(), 30);
    let lengths: Vec<f32> = steps.iter().map(|[dx, dz]| dx.hypot(*dz)).collect();
    assert!(
        lengths
            .iter()
            .all(|length| (2.0 - 1e-3..=5.0 + 1e-3).contains(length)),
        "{lengths:?}"
    );
    assert!(lengths.iter().any(|&length| length < 2.5) && lengths.iter().any(|&length| length > 4.6));
    for axis in 0..2 {
        assert!(steps.iter().any(|step| step[axis] < -0.5), "{steps:?}");
        assert!(steps.iter().any(|step| step[axis] > 0.5), "{steps:?}");
    }
    arena.stop().await;
}

/// WLD-058: the walk grid applies to placement and wander goals; a straight chase and path
/// walking do not test it.
#[tokio::test]
async fn wld_058_walk_grid_applies_to_placement_and_wander_goals_and_not_to_chases() {
    let _timed = Timed::start("wld_058");
    // Cell (7, 7) is the wander goal; column 6 of rows 12 to 19 is a wall; the east half of
    // the spawn rectangle (columns 12 to 15, rows 2 to 5) is blocked.
    let mut blocked = vec![(7, 7)];
    blocked.extend((12..20).map(|j| (6, j)));
    blocked.extend((12..16).flat_map(|i| (2..6).map(move |j| (i, j))));
    let walk = grid(20, 20, &blocked);
    let content = ai()
        .grid(walk.clone())
        .part("npc", "chase_gap = 0.0\n")
        .part(
            "wander",
            "player_radius = 0.0\ndirection = 'quadrant'\nquadrant = [1, 1]\noffset_min = 3.0\noffset_max = 3.0\n",
        )
        .templates(&rows(&[
            (1, "nation = 2\nwalk_speed = 12.0"),
            (2, "nation = 2"),
            (3, "nation = 2\nrun_speed = 2.0"),
        ]))
        .combat(&rows(&[(1, "idle_time = 0.1"), (2, ""), (3, "attack_range = 0.0")]))
        .zone(
            "
[[spawn]]
template = 1
position = [4.5, 0.0, 4.5]
heading = 0.0
move = 'wander'

[[spawn]]
template = 2
area = { rect = [10.1, 2.1, 15.9, 5.9] }
count = 12

[[spawn]]
template = 3
position = [3.5, 0.0, 15.5]
heading = 0.0
",
        );
    let arena = Arena::start(content, &[player("Target", 12.5, 15.5)]).await;
    // Placement: every drawn point is on a walkable cell, so none in the blocked half.
    let placed: Vec<_> = arena.entries[0]
        .npcs()
        .filter(|npc| npc.template == 2)
        .map(|npc| [npc.position[0], npc.position[2]])
        .collect();
    assert_eq!(placed.len(), 12);
    assert!(
        placed.iter().all(|&at| walk.is_walkable(at) && at[0] < 12.0),
        "{placed:?}"
    );

    arena
        .apply(Command::OrderNpc {
            npc: arena.npcs[&3],
            target: arena.ids[0],
            leash: 40.0,
        })
        .await;
    arena.tick(4).await;
    // Wander goals: the goal (7.5, 7.5) is on a blocked cell, so the wander does not start.
    let stayed = arena.brain(1).await;
    assert_eq!((stayed.state, stayed.position), ("standing", [4.5, 0.0, 4.5]));
    // A straight chase steps onto the blocked wall cell at once.
    let chaser = arena.brain(3).await.position;
    assert_eq!(chaser, [6.5, 0.0, 15.5]);
    assert!(!walk.is_walkable([chaser[0], chaser[2]]));
    arena.stop().await;
}

/// WLD-062: who searches (not `peaceful`, a search range above 0, no `object` flag) and who is
/// a candidate: a living player of another nation in range that is neither a game master nor
/// protected; none for `ignore_players`; for a guard also NPCs of another nation without the
/// `object` flag.
#[tokio::test]
async fn wld_062_search_candidates_and_searchers_follow_their_conditions() {
    let _timed = Timed::start("wld_062");
    let wide = "search_range = 16.0\naggression = 'aggressive'";
    let content = ai()
        .templates(&rows(&[
            (1, "nation = 2\nrun_speed = 0.0"),
            (2, "nation = 2"),
            (3, "nation = 2"),
            (4, "nation = 2"),
            (5, "nation = 2"),
            (6, "nation = 3\nrun_speed = 0.0"),
            (7, "nation = 2"),
        ]))
        .combat(&rows(&[
            (1, wide),
            (2, "search_range = 16.0\naggression = 'peaceful'"),
            (3, "search_range = 0.0\naggression = 'aggressive'"),
            (
                4,
                "search_range = 16.0\naggression = 'peaceful'\nflags = ['object']",
            ),
            (5, &format!("{wide}\nflags = ['ignore_players']")),
            (
                6,
                &format!("{wide}\nattack_range = 0.0\nflags = ['guard', 'ignore_players']"),
            ),
            (7, wide),
        ]))
        .zone(&spawns(&[
            (1, 10.0, 10.0),
            (2, 10.0, 12.0),
            (3, 10.0, 14.0),
            (4, 10.0, 18.0),
            (5, 10.0, 16.0),
            (6, 10.0, 20.0),
            (7, 60.0, 10.0),
        ]));
    let arena = Arena::start(
        content,
        &[
            player("Operator", 11.0, 10.0).gm(),
            player("Protected", 12.0, 10.0),
            player("Fallen", 12.5, 10.0).dead(),
            player("Kin", 13.0, 10.0).nation(2),
            player("Normal", 14.0, 10.0),
        ],
    )
    .await;
    arena.apply(Command::Protect(arena.ids[1], true)).await;
    arena.tick(2).await;
    // The four nearer players are a game master, protected, dead and of the NPC's nation.
    assert_eq!(arena.brain(1).await.target, Some(arena.ids[4]));
    // Peaceful, no search range, a (peaceful) object, `ignore_players`, and nobody within 16 m.
    for template in [2, 3, 4, 5, 7] {
        assert_eq!(arena.brain(template).await.target, None, "template {template}");
    }
    // The guard takes the nearest NPC of another nation: the object 2 m away is no candidate.
    assert_eq!(arena.brain(6).await.target, Some(arena.npcs[&5]));
    arena.stop().await;
}

/// Four searchers that never move: an aggressive one at (10, 10) with a 16 m range, one at
/// (50, 30) with 3 m, a `passive` one at (70, 10) and a `passive_family` one at (70, 12).
fn pick_content(pick: &str, late: bool) -> Content {
    let still = "nation = 2\nrun_speed = 0.0";
    ai().part(
        "npc",
        &format!("search_pick = '{pick}'\nsearch_filter_late = {late}\n"),
    )
    .templates(&rows(&[(1, still), (2, still), (3, still), (4, still)]))
    .combat(&rows(&[
        (1, "search_range = 16.0\naggression = 'aggressive'"),
        (2, "search_range = 3.0\naggression = 'aggressive'"),
        (3, "search_range = 8.0\naggression = 'passive'"),
        (4, "search_range = 8.0\naggression = 'passive_family'"),
    ]))
    .zone(&spawns(&[
        (1, 10.0, 10.0),
        (2, 50.0, 30.0),
        (3, 70.0, 10.0),
        (4, 70.0, 12.0),
    ]))
}

/// WLD-064: candidates are visited in increasing `EntityId`; `nearest` replaces the pick only
/// when strictly nearer, `farthest` when at the same or a greater distance.
#[tokio::test]
async fn wld_064_nearest_and_farthest_picks_break_equal_distances_by_entity_id() {
    let _timed = Timed::start("wld_064 picks");
    for (pick, expected) in [("nearest", [1, 2]), ("farthest", [0, 3])] {
        let arena = Arena::start(
            pick_content(pick, false),
            &[
                player("First", 15.0, 10.0),
                player("Second", 8.0, 10.0),
                // Both 2 m from the second searcher.
                player("TieLow", 48.0, 30.0),
                player("TieHigh", 50.0, 28.0),
            ],
        )
        .await;
        arena.tick(2).await;
        for (template, want) in (1..).zip(expected) {
            let brain = arena.brain(template).await;
            assert_eq!(
                (brain.state, brain.target),
                ("attacking", Some(arena.ids[want])),
                "{pick}: template {template}"
            );
        }
        arena.stop().await;
    }
}

/// WLD-064: `passive` takes only players of its damage list, `passive_family` those or its
/// current target. A candidate that fails the filter is skipped, or, with
/// `npc.search_filter_late`, still sets the distance that later candidates must beat.
#[tokio::test]
async fn wld_064_passive_filters_skip_candidates_or_with_the_late_filter_hide_later_ones() {
    let _timed = Timed::start("wld_064 filters");
    for late in [false, true] {
        // `Fresh` is visited first and is the farther of the two from both searchers.
        let arena = Arena::start(
            pick_content("farthest", late),
            &[player("Fresh", 75.0, 11.0), player("Hurt", 72.0, 11.0)],
        )
        .await;
        let (fresh, hurt) = (arena.ids[0], arena.ids[1]);
        let (passive, family) = (arena.npc(3).await, arena.npc(4).await);
        arena
            .apply(Command::RecordNpcDamage {
                npc: passive,
                striker: hurt,
            })
            .await;
        arena
            .apply(Command::SeedSearchTarget {
                npc: family,
                target: fresh,
            })
            .await;
        arena.tick(2).await;
        // `Fresh` did the passive one no damage. Skipped, the nearer `Hurt` is picked; with
        // the late filter its 5 m is the distance to beat, which `Hurt` at 2 m does not.
        assert_eq!(
            arena.brain(3).await.target,
            (!late).then_some(hurt),
            "late {late}"
        );
        // The family one keeps its current target, which is in no damage list.
        assert_eq!(arena.brain(4).await.target, Some(fresh), "late {late}");
        arena.stop().await;
    }
}

/// WLD-065: with `npc.forget_on_empty_search`, a search that finds no candidate clears the
/// NPC's damage list, its total damage and its target. An NPC that does not search keeps them.
#[tokio::test]
async fn wld_065_empty_search_forgets_damage_list_total_and_target_when_switched_on() {
    let _timed = Timed::start("wld_065");
    let content = ai()
        .part("npc", "forget_on_empty_search = true\n")
        .templates(&rows(&[(1, "nation = 2\nrun_speed = 0.0"), (2, "nation = 2")]))
        .combat(&rows(&[
            (1, "search_range = 4.0\naggression = 'aggressive'"),
            (2, "search_range = 4.0\naggression = 'peaceful'"),
        ]))
        .zone(&spawns(&[(1, 10.0, 10.0), (2, 10.0, 12.0)]));
    let arena = Arena::start(content, &[player("Distant", 20.0, 10.0)]).await;
    for template in [1, 2] {
        let npc = arena.npcs[&template];
        let striker = arena.ids[0];
        arena.apply(Command::RecordNpcDamage { npc, striker }).await;
        assert_eq!(arena.vitals(template).await.total, 1);
    }
    arena
        .apply(Command::SeedSearchTarget {
            npc: arena.npcs[&1],
            target: arena.ids[0],
        })
        .await;
    arena.tick(2).await;
    // The searcher found nobody within 4 m.
    let forgot = arena.vitals(1).await;
    assert_eq!((forgot.total, forgot.list.len()), (0, 0));
    assert_eq!(arena.brain(1).await.target, None);
    // The peaceful one never searches, so it forgets nothing.
    let kept = arena.vitals(2).await;
    assert_eq!((kept.total, kept.list.get(&arena.chars[0])), (1, Some(&1)));
    arena.stop().await;
}

fn struck_content() -> Content {
    ai().part("leash", "react_max = 9.0\n")
}

/// WLD-066: a strike changes nothing in the NPC's targeting when the attacker is of its
/// nation, is a game master it ignores, when it is an object, fainting or dead; the strike
/// still counts in the damage list.
#[tokio::test]
async fn wld_066_strikes_by_own_nation_gm_or_on_object_fainting_or_dead_npc_change_no_target() {
    let _timed = Timed::start("wld_066");
    let content = struck_content()
        .templates(&rows(&[
            (1, "nation = 1"),
            (2, "nation = 2"),
            (3, "nation = 2"),
            (4, "nation = 2"),
            (5, "nation = 2"),
        ]))
        .combat(&rows(&[
            (1, ""),
            (2, "aggression = 'peaceful'\nflags = ['object']"),
            (3, ""),
            (4, "hp_max = 1"),
            (5, ""),
        ]))
        .zone(&spawns(&[
            (1, 10.0, 10.0),
            (2, 10.0, 11.0),
            (3, 10.0, 12.0),
            (4, 10.0, 13.0),
            (5, 10.0, 14.0),
        ]));
    let arena = Arena::start(
        content,
        &[player("Close", 11.0, 12.0), player("Operator", 10.0, 12.0).gm()],
    )
    .await;
    let close = arena.chars[0];
    // Its own nation, an object, and a game master: no target, and the damage is listed.
    for (striker, template) in [(0, 1), (0, 2), (1, 3)] {
        arena.strike(striker, template).await;
        assert_eq!(arena.brain(template).await.target, None, "template {template}");
        let vitals = arena.vitals(template).await;
        assert_eq!((vitals.total, vitals.list[&arena.chars[striker]]), (1, 1));
    }
    // Fainting: an ordinary player's strike is listed and gives no target either.
    arena.apply(Command::FaintNpc(arena.npcs[&3])).await;
    arena.strike(0, 3).await;
    let fainted = arena.brain(3).await;
    assert_eq!((fainted.state, fainted.target), ("fainting", None));
    let vitals = arena.vitals(3).await;
    assert_eq!((vitals.total, vitals.list[&close]), (2, 1));
    // Dead: the killing strike leaves it without a reaction, and a later one changes nothing.
    arena.strike(0, 4).await;
    let killed = arena.brain(4).await;
    arena.strike(1, 4).await;
    assert_eq!(
        (killed.state, arena.brain(4).await.target),
        ("dead", killed.target)
    );
    assert_eq!(arena.vitals(4).await.total, 1);
    // The same strike on an ordinary live NPC of another nation does give it a target.
    arena.strike(0, 5).await;
    assert_eq!(arena.brain(5).await.target, Some(arena.ids[0]));
    arena.stop().await;
}

/// Strikes and skill hits of the template-12 and template-22 NPCs remove 1 hp; every other
/// strike or hit, players' included, removes none. `retarget` always switches.
const ZERO_DAMAGE_RULES: &str = r#"
local function hp(attacker)
    return if attacker.kind ~= "player"
        and (attacker.template.id == 12 or attacker.template.id == 22) then 1 else 0
end
return {
    hit_chance = function() return "normal" end,
    damage = function(attacker)
        return {hp = hp(attacker), mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    skill_damage = function(caster)
        return {hp = hp(caster), mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    retarget = function() return "switch" end,
}
"#;

/// WLD-066: "A zero-damage strike by an NPC causes no target reaction. A player's zero-damage
/// strike can still cause one. The strike still counts in the damage list (WLD-084)." An idle
/// NPC struck by an NPC for 0 hp keeps no target, its state and its delay, where a 1 hp strike
/// makes it fight; a `passive_family` NPC struck for 0 takes nobody and calls no family (WLD-067),
/// where a 1 hp strike does both. A player's 0 hp strike gives the NPC its target and a fight,
/// with a 0 entry in the damage list; an NPC's 0 hp strike then keeps that target although
/// `retarget` would switch, where its 1 hp strike switches.
#[tokio::test]
async fn wld_066_npc_zero_damage_strike_changes_no_target_state_or_delay_and_player_one_still_reacts() {
    let _timed = Timed::start("wld_066_zero");
    let peaceful = "aggression = 'peaceful'";
    let content = struck_content()
        .rules(ZERO_DAMAGE_RULES)
        .templates(&rows(&[
            (1, "nation = 2"),
            (2, "nation = 2"),
            (3, "nation = 2"),
            (4, "nation = 2"),
            (5, "nation = 2"),
            (11, ""),
            (12, ""),
        ]))
        .combat(&rows(&[
            (1, peaceful),
            (2, peaceful),
            (3, peaceful),
            (4, "aggression = 'passive_family'\nfamily = 7\nsearch_range = 4.0"),
            (5, "family = 7"),
            (11, peaceful),
            (12, peaceful),
        ]))
        .zone(&spawns(&[
            (1, 10.0, 10.0),
            (11, 11.5, 10.0),
            (2, 10.0, 30.0),
            (12, 11.5, 30.0),
            (3, 40.0, 10.0),
            (4, 40.0, 50.0),
            (5, 42.0, 50.0),
        ]));
    let arena = Arena::start(content, &[player("Close", 41.5, 10.0)]).await;
    let (zero, one) = (arena.npc(11).await, arena.npc(12).await);

    // An idle NPC, 1.5 m from the striker (in its reach, WLD-069): 0 hp changes nothing.
    for template in [1, 4] {
        let before = arena.brain(template).await;
        assert_ne!(before.delay, 0, "template {template}");
        arena.npc_strike(zero, arena.npc(template).await).await;
        let brain = arena.brain(template).await;
        assert_eq!(
            (
                brain.state,
                brain.target,
                brain.delay,
                brain.last_action,
                brain.returning,
                brain.position
            ),
            (
                before.state,
                None,
                before.delay,
                before.last_action,
                before.returning,
                before.position
            ),
            "template {template}"
        );
        assert_eq!(arena.vitals(template).await.hp, 100, "template {template}");
    }
    // Template 4's family was not called.
    assert_eq!(arena.brain(5).await.target, None);

    // The same strike for 1 hp: the NPC takes the striker and fights it with delay 0.
    arena.npc_strike(one, arena.npc(2).await).await;
    let brain = arena.brain(2).await;
    assert_eq!(
        (brain.state, brain.target, brain.delay),
        ("fighting", Some(one), 0)
    );
    // A `passive_family` NPC struck for 1 hp takes the striker and calls its family.
    arena.npc_strike(one, arena.npc(4).await).await;
    assert_eq!(arena.brain(4).await.target, Some(one));
    let helper = arena.brain(5).await;
    assert_eq!((helper.state, helper.target), ("tracing", Some(one)));

    // A player's 0 hp strike, 1.5 m away: the NPC takes the player and fights; the strike is
    // listed with 0.
    let close = arena.ids[0];
    arena.strike(0, 3).await;
    let fought = arena.brain(3).await;
    assert_eq!(
        (fought.state, fought.target, fought.delay),
        ("fighting", Some(close), 0)
    );
    let vitals = arena.vitals(3).await;
    assert_eq!(
        (vitals.hp, vitals.total, vitals.list.get(&arena.chars[0])),
        (100, 0, Some(&0))
    );
    // An NPC's 0 hp strike on it keeps the player as its target (no `retarget`, WLD-068).
    arena.npc_strike(zero, arena.npc(3).await).await;
    let kept = arena.brain(3).await;
    assert_eq!(
        (kept.state, kept.target, kept.delay, kept.last_action),
        ("fighting", Some(close), fought.delay, fought.last_action)
    );
    // An NPC's 1 hp strike switches it.
    arena.npc_strike(one, arena.npc(3).await).await;
    assert_eq!(arena.brain(3).await.target, Some(one));
    arena.stop().await;
}

/// WLD-066 through a skill (SKS-081): an NPC's skill hit that removes 0 hp gives the struck NPC
/// no target and leaves it in its idle round; the same skill removing 1 hp makes it react.
#[tokio::test]
async fn wld_066_npc_zero_damage_skill_hit_gives_no_reaction() {
    let _timed = Timed::start("wld_066_skill");
    let peaceful = "aggression = 'peaceful'";
    let caster = "attack_style = 'ranged'\nattack_range = 6.0\ncast_skill = 201";
    let content = struck_content()
        .rules(ZERO_DAMAGE_RULES)
        .file(
            "tables/skills.toml",
            "[[row]]\nid = 201\nname = 'test.bolt'\naim = 'target'\naffects = 'enemies'\nrange = 9.0\n",
        )
        .file(
            "tables/skill_effects.toml",
            "[[row]]\nskill = 201\norder = 0\nkind = 'spell'\namount = -4\n",
        )
        .templates(&rows(&[(1, "nation = 2"), (2, "nation = 2"), (21, ""), (22, "")]))
        .combat(&rows(&[(1, peaceful), (2, peaceful), (21, caster), (22, caster)]))
        .zone(&spawns(&[
            (1, 10.0, 10.0),
            (21, 14.0, 10.0),
            (2, 10.0, 40.0),
            (22, 14.0, 40.0),
        ]));
    let mut arena = Arena::start(content, &[player("Watcher", 12.0, 12.0)]).await;
    let (zero, one) = (arena.npc(21).await, arena.npc(22).await);
    let (quiet, struck) = (arena.npc(1).await, arena.npc(2).await);
    for (caster, target) in [(zero, quiet), (one, struck)] {
        arena
            .apply(Command::OrderNpc {
                npc: caster,
                target,
                leash: 30.0,
            })
            .await;
    }
    arena.messages(0).await;
    let mut landed = false;
    for _ in 0..40 {
        arena.tick(1).await;
        landed |= arena.messages(0).await.iter().any(|message| {
            matches!(message, ServerMessage::SkillEffect(effect)
                if effect.caster == Some(zero) && effect.entries.iter().any(|hit| hit.target == quiet))
        });
        if landed && arena.brain_of(struck).await.target.is_some() {
            break;
        }
    }
    assert!(landed, "the 0 hp skill never landed");
    // It keeps to its idle round (standing, or wandering off), with no target.
    let brain = arena.brain_of(quiet).await;
    assert!(matches!(brain.state, "standing" | "moving"), "{}", brain.state);
    assert_eq!(brain.target, None);
    assert_eq!(arena.vitals_of(quiet).await.hp, 100);
    assert_eq!(arena.brain_of(struck).await.target, Some(one));
    assert!(arena.vitals_of(struck).await.hp < 100);
    arena.stop().await;
}

/// WLD-068: an NPC with no target takes the attacker; one with another target asks the rule
/// `retarget` and switches only on `switch`.
#[tokio::test]
async fn wld_068_untargeted_npc_takes_the_attacker_and_retarget_rule_keeps_or_switches() {
    let _timed = Timed::start("wld_068");
    let content = struck_content()
        .templates(&rows(&[(1, "nation = 2\nrun_speed = 0.0")]))
        .combat(&rows(&[(1, "attack_interval = 60.0")]))
        .zone(&spawns(&[(1, 10.0, 10.0)]));
    let arena = Arena::start(
        content,
        &[player("Close", 11.0, 10.0), player("Medium", 12.0, 10.0)],
    )
    .await;
    let (close, medium) = (arena.ids[0], arena.ids[1]);
    assert_eq!(arena.brain(1).await.target, None);
    arena.strike(0, 1).await;
    assert_eq!(arena.brain(1).await.target, Some(close));
    // The rule sees hp 98 and answers `keep`.
    arena.strike(1, 1).await;
    assert_eq!(arena.brain(1).await.target, Some(close));
    // It sees hp 97 and answers `switch`.
    arena.strike(1, 1).await;
    assert_eq!(arena.brain(1).await.target, Some(medium));
    arena.stop().await;
}

/// WLD-069: "Against an NPC use the ordinary reach test and NPC leash." An idle NPC struck by an
/// NPC fights (delay 0) when the striker is in its reach (WLD-060 result 1), whatever
/// `npc.react_fight_factor`; out of reach it tries the initial reaction path (tracing, delay 0)
/// while the striker is within the NPC leash (`chase_range` from home, WLD-061), also beyond
/// `leash.react_max`; past that leash nothing changes but the target. A striker outside the
/// NPC's confine (result −1) makes it give up. A player striker keeps the player rule.
#[tokio::test]
async fn wld_069_npc_striker_uses_the_reach_test_and_npc_leash() {
    let _timed = Timed::start("wld_069_npc");
    let peaceful = "aggression = 'peaceful'";
    // A 1 m player fight radius (0.5 × the 2 m attack range), `react_max` 9 m, `chase_range` 30 m.
    let content = struck_content()
        .part("npc", "react_fight_factor = 0.5\n")
        .templates(&rows(&[
            (1, "nation = 2"),
            (2, "nation = 2"),
            (3, "nation = 2"),
            (4, "nation = 2"),
            (5, "nation = 2"),
            (11, ""),
            (12, ""),
            (13, ""),
            (14, ""),
        ]))
        .combat(&rows(&[
            (1, peaceful),
            (2, peaceful),
            (3, peaceful),
            (4, peaceful),
            (5, peaceful),
            (11, peaceful),
            (12, peaceful),
            (13, peaceful),
            (14, peaceful),
        ]))
        .zone(&format!(
            "{}[[spawn]]\ntemplate = 4\nposition = [10.0, 0.0, 50.0]\nheading = 0.0\nconfine = [8.0, 48.0, 12.0, 52.0]\n",
            spawns(&[
                (1, 10.0, 10.0),
                (11, 11.5, 10.0),
                (2, 10.0, 30.0),
                (12, 22.0, 30.0),
                (3, 60.0, 10.0),
                (13, 65.0, 50.0),
                (14, 13.5, 50.0),
                (5, 10.0, 70.0),
            ])
        ));
    let arena = Arena::start(content, &[player("Near", 10.0, 71.5)]).await;
    // Template 3 stands 40 m from its home, 10 m past its leash.
    let far = arena.npc(3).await;
    arena.apply(Command::MoveNpc(far, [60.0, 0.0, 50.0])).await;

    // 1.5 m is in reach (≤ the 2 m attack range, < 3 m + 0.5 m body radius) although beyond the
    // player fight radius; 12 m is beyond `react_max` but within the leash.
    for (striker, template, state) in [(11, 1, "fighting"), (12, 2, "tracing")] {
        let striker = arena.npc(striker).await;
        let before = arena.brain(template).await;
        assert_ne!(before.delay, 0, "template {template}");
        arena.npc_strike(striker, arena.npc(template).await).await;
        let brain = arena.brain(template).await;
        assert_eq!(
            (brain.state, brain.target, brain.delay),
            (state, Some(striker), 0),
            "template {template}"
        );
    }

    // 5 m away, out of reach and under `react_max`, but past the NPC leash: it takes the
    // striker and keeps its state and current delay.
    let striker = arena.npc(13).await;
    let before = arena.brain_of(far).await;
    arena.npc_strike(striker, far).await;
    let brain = arena.brain_of(far).await;
    assert_eq!(brain.target, Some(striker));
    assert_eq!(
        (
            brain.state,
            brain.delay,
            brain.last_action,
            brain.returning,
            brain.position
        ),
        (
            "standing",
            before.delay,
            before.last_action,
            false,
            [60.0, 0.0, 50.0]
        )
    );

    // 3.5 m away but outside template 4's confine: reach result −1 gives up and returns home.
    arena.npc_strike(arena.npc(14).await, arena.npc(4).await).await;
    let gave_up = arena.brain(4).await;
    assert_eq!(
        (gave_up.state, gave_up.target, gave_up.returning),
        ("moving", None, true)
    );

    // A player 1.5 m away is beyond the player fight radius: under `react_max` it traces.
    arena.strike(0, 5).await;
    let brain = arena.brain(5).await;
    assert_eq!(
        (brain.state, brain.target, brain.delay),
        ("tracing", Some(arena.ids[0]), 0)
    );
    arena.stop().await;
}

/// A guard companion kind (FMS-110) of template 9.
const GUARD_KIND: &str = "[[row]]\nid = 1\nkey = 'test_guard'\nrole = 'guard'\ntemplate = 9\n";

/// FMS-033: monsters "react to a companion's strike as to a player's (WLD-068, WLD-069)". An
/// idle monster struck by a companion takes the companion (cause `react`) and, with a the NPC
/// distance to the companion, fights (delay 0) when a ≤ `npc.react_fight_factor` × its attack
/// range although the companion is out of its reach; otherwise it traces (delay 0) only under
/// `leash.react_max`, also past its NPC leash; at or beyond `react_max` its state and delay stay,
/// also within its NPC leash. A plain NPC striker at the same distance keeps the NPC rule.
/// WLD-067 is not named by FMS-033: a companion striker calls for help as an NPC striker does
/// (a `passive_family` that takes it calls its family; a boss calls nobody), where a player
/// striker the boss switches to calls any family.
#[tokio::test]
async fn fms_033_monster_reacts_to_a_companion_strike_as_to_a_player_strike() {
    let _timed = Timed::start("fms_033");
    let peaceful = "aggression = 'peaceful'";
    // The default 2 m attack range and fight factor 2 (a 4 m player fight radius), the default
    // 30 m `chase_range`, `react_max` 9 m.
    let content = struck_content()
        .file("tables/companion_kinds.toml", GUARD_KIND)
        .templates(&rows(&[
            (1, "nation = 2"),
            (2, "nation = 2"),
            (3, "nation = 2"),
            (4, "nation = 2"),
            (5, "nation = 2"),
            (6, "nation = 2"),
            (7, "nation = 2"),
            (8, "nation = 2"),
            (9, ""),
            (11, ""),
        ]))
        .combat(&rows(&[
            (1, peaceful),
            (2, peaceful),
            (3, peaceful),
            (4, peaceful),
            (5, "aggression = 'peaceful'\nflags = ['boss']\nsearch_range = 4.0"),
            (6, ""),
            (7, "aggression = 'passive_family'\nfamily = 7\nsearch_range = 4.0"),
            (8, "family = 7"),
            (9, peaceful),
            (11, peaceful),
        ]))
        .zone(&spawns(&[
            (1, 5.0, 5.0),
            (2, 5.0, 25.0),
            (3, 30.0, 5.0),
            (4, 5.0, 45.0),
            (11, 8.0, 45.0),
            (5, 55.0, 5.0),
            (6, 57.0, 5.0),
            (7, 55.0, 55.0),
            (8, 57.0, 55.0),
        ]));
    let arena = Arena::start(content, &[player("Owner", 55.0, 12.0)]).await;
    let owner = arena.ids[0];
    let guard = match arena
        .command(Command::SummonGuard {
            owner,
            kind: 1,
            at: [8.0, 0.0, 5.0],
        })
        .await
    {
        Some(Reply::Spawned(id)) => id,
        other => panic!("{other:?}"),
    };
    // Template 3 stands 40 m from its home, 10 m past its NPC leash.
    let far = arena.npc(3).await;
    arena.apply(Command::MoveNpc(far, [30.0, 0.0, 45.0])).await;

    // 3 m: out of the monster's reach (beyond its 2 m attack range) but inside the 4 m player
    // fight radius: it fights. 5 m from the moved one: beyond the fight radius, under
    // `react_max` and past the NPC leash: it traces.
    for (at, struck, state) in [
        ([8.0, 0.0, 5.0], arena.npc(1).await, "fighting"),
        ([35.0, 0.0, 45.0], far, "tracing"),
    ] {
        arena.apply(Command::MoveNpc(guard, at)).await;
        let before = arena.brain_of(struck).await;
        assert_ne!(before.delay, 0, "{state}");
        arena.npc_strike(guard, struck).await;
        let brain = arena.brain_of(struck).await;
        assert_eq!(
            (brain.state, brain.target, brain.delay),
            (state, Some(guard), 0),
            "{state}"
        );
    }

    // 12 m: beyond `react_max`, within the NPC leash: it takes the companion and keeps its
    // state and current delay.
    arena.apply(Command::MoveNpc(guard, [17.0, 0.0, 25.0])).await;
    let before = arena.brain(2).await;
    arena.npc_strike(guard, arena.npc(2).await).await;
    let brain = arena.brain(2).await;
    assert_eq!(
        (
            brain.state,
            brain.target,
            brain.delay,
            brain.last_action,
            brain.position
        ),
        (
            "standing",
            Some(guard),
            before.delay,
            before.last_action,
            before.position
        )
    );

    // A plain NPC striker 3 m away is out of reach (WLD-060 result 0): it traces.
    let plain = arena.npc(11).await;
    arena.npc_strike(plain, arena.npc(4).await).await;
    let brain = arena.brain(4).await;
    assert_eq!(
        (brain.state, brain.target, brain.delay),
        ("tracing", Some(plain), 0)
    );

    // WLD-067: the boss takes the companion and fights it, and calls nobody.
    let helper = arena.npc(6).await;
    arena.apply(Command::MoveNpc(guard, [58.0, 0.0, 5.0])).await;
    arena.npc_strike(guard, arena.npc(5).await).await;
    let boss = arena.brain(5).await;
    assert_eq!((boss.state, boss.target), ("fighting", Some(guard)));
    assert_eq!(arena.brain_of(helper).await.target, None);
    // The owner's strikes: hp 98 keeps the companion, hp 97 switches to the player (`retarget`),
    // and the boss calls any family.
    arena.strike(0, 5).await;
    assert_eq!(arena.brain(5).await.target, Some(guard));
    assert_eq!(arena.brain_of(helper).await.target, None);
    arena.strike(0, 5).await;
    assert_eq!(arena.brain(5).await.target, Some(owner));
    let called = arena.brain_of(helper).await;
    assert_eq!((called.state, called.target), ("tracing", Some(owner)));

    // A `passive_family` monster takes the companion and calls its family.
    arena.apply(Command::MoveNpc(guard, [52.0, 0.0, 55.0])).await;
    arena.npc_strike(guard, arena.npc(7).await).await;
    assert_eq!(arena.brain(7).await.target, Some(guard));
    let called = arena.brain(8).await;
    assert_eq!((called.state, called.target), ("tracing", Some(guard)));
    arena.stop().await;
}

/// WLD-069 (Q-1552): an NPC struck while `standing`, `moving` or `sleeping` first takes the fight
/// test: within `npc.react_fight_factor` × its attack range it fights with delay 0, also beyond
/// `leash.react_max`. Otherwise, only under `react_max`, it tries the initial reaction path:
/// success traces with delay 0, failure (no route, WLD-059) leaves it standing with delay 0.
/// At or beyond `react_max` nothing changes: its state and current delay stay, in each idle state.
#[tokio::test]
async fn wld_069_struck_idle_npc_fights_in_factor_range_traces_under_react_max_or_stands() {
    let _timed = Timed::start("wld_069");
    // Template 8's player stands in a walled square (cells 46 to 54 by 16 to 24) with no way in.
    let wall: Vec<(u32, u32)> = (46..=54)
        .flat_map(|i| (16..=24).map(move |j| (i, j)))
        .filter(|&(i, j)| i == 46 || i == 54 || j == 16 || j == 24)
        .collect();
    let peaceful = "aggression = 'peaceful'";
    let content = struck_content()
        .grid(grid(64, 64, &wall))
        .part(
            "wander",
            "player_radius = 0.0\ndirection = 'quadrant'\noffset_min = 3.0\noffset_max = 3.0\nmax_from_home = 5.0\n",
        )
        .templates(&rows(&[
            (1, "nation = 2"),
            (2, "nation = 2"),
            (3, "nation = 2"),
            (4, "nation = 2"),
            (5, "nation = 2"),
            (6, "nation = 2"),
            (7, "nation = 2\nwalk_speed = 0.5"),
            (8, "nation = 2"),
        ]))
        .combat(&rows(&[
            (1, peaceful),
            (2, peaceful),
            (3, peaceful),
            (4, peaceful),
            (5, "aggression = 'peaceful'\nattack_range = 6.0"),
            (6, peaceful),
            (7, "aggression = 'peaceful'\nidle_time = 0.1"),
            (8, "aggression = 'peaceful'\nflags = ['grid_chase']"),
        ]))
        .zone(&format!(
            "{}[[spawn]]\ntemplate = 7\nposition = [40.0, 0.0, 40.0]\nheading = 0.0\nmove = 'wander'\n",
            spawns(&[
                (1, 15.0, 10.0),
                (2, 11.0, 10.0),
                (3, 9.0, 10.0),
                (4, 18.0, 19.0),
                (5, 18.0, 21.0),
                (6, 20.0, 22.0),
                (8, 50.5, 13.5),
            ])
        ));
    let arena = Arena::start(
        content,
        &[
            player("Medium", 18.0, 10.0),
            player("Distant", 20.0, 10.0),
            player("Walled", 50.5, 20.5),
        ],
    )
    .await;
    // Template 7 starts its wander; template 6 falls asleep.
    for _ in 0..40 {
        if arena.brain(7).await.state == "moving" {
            break;
        }
        arena.tick(1).await;
    }
    arena.apply(Command::SleepNpc(arena.npc(6).await)).await;
    assert_eq!(arena.brain(7).await.state, "moving");
    assert_eq!(arena.brain(6).await.state, "sleeping");

    // The default `react_max` 9 m and 2 × the 2 m attack range (6 m for template 5):
    // 3 m fights; 7 m traces; 11 m with a 12 m fight radius fights although beyond `react_max`;
    // 7 m with no route stands.
    for (striker, template, state) in [
        (0, 1, "fighting"),
        (0, 2, "tracing"),
        (0, 5, "fighting"),
        (2, 8, "standing"),
    ] {
        let before = arena.brain(template).await;
        assert_ne!(before.delay, 0, "template {template}");
        arena.strike(striker, template).await;
        let brain = arena.brain(template).await;
        assert_eq!(
            (brain.state, brain.target, brain.delay),
            (state, Some(arena.ids[striker]), 0),
            "template {template}"
        );
    }
    // Exactly at 9 m (template 4), and beyond it while standing (3, 11 m), sleeping (6, 12 m)
    // and moving (7, 30 m or more): it takes the striker but keeps its state and current delay.
    for (striker, template, state) in [
        (0, 4, "standing"),
        (1, 3, "standing"),
        (1, 6, "sleeping"),
        (1, 7, "moving"),
    ] {
        let before = arena.brain(template).await;
        arena.strike(striker, template).await;
        let brain = arena.brain(template).await;
        assert_eq!(brain.target, Some(arena.ids[striker]), "template {template}");
        assert_eq!(
            (
                brain.state,
                brain.delay,
                brain.last_action,
                brain.returning,
                brain.position
            ),
            (
                state,
                before.delay,
                before.last_action,
                before.returning,
                before.position
            ),
            "template {template}"
        );
    }
    arena.stop().await;
}

/// WLD-069 (Q-1576): a reaction keeps the NPC's current step. A path walker struck on a walk
/// step keeps the step's end as its position and goes `fighting`; no `EntityMove` (no `stop`) is
/// sent for it, then or while it fights.
#[tokio::test]
async fn wld_069_struck_walker_keeps_its_step_end_and_sends_no_stop() {
    let _timed = Timed::start("wld_069_walker");
    let content = ai()
        .templates(&rows(&[(1, "nation = 2\nwalk_speed = 2.0")]))
        .combat(&rows(&[(1, "idle_time = 0.1")]))
        .zone(
            "
[[spawn]]
template = 1
position = [10.0, 0.0, 10.0]
heading = 0.0
move = 'path_loop'
path = [[19.0, 10.0], [10.0, 10.0]]
",
        );
    let mut arena = Arena::start(content, &[player("Striker", 14.0, 12.0)]).await;
    let npc = arena.npcs[&1];
    for _ in 0..40 {
        if arena.brain(1).await.position != [10.0, 0.0, 10.0] {
            break;
        }
        arena.tick(1).await;
    }
    let walked = moves_of(&arena.messages(0).await, npc);
    assert_eq!(
        walked
            .iter()
            .map(|&(_, mode, position)| (mode, position))
            .collect::<Vec<_>>(),
        [(MoveMode::Walk, [13.0, 0.0, 10.0])]
    );
    let before = arena.brain(1).await;
    assert_eq!((before.state, before.position), ("moving", [13.0, 0.0, 10.0]));

    // Struck 1 m from the step's end, while clients still draw the step.
    arena
        .harness
        .server()
        .place_character_for_test(arena.chars[0], 1, [14.0, 0.0, 10.0], 0.0)
        .await
        .unwrap();
    arena.strike(0, 1).await;
    let struck = arena.brain(1).await;
    assert_eq!(
        (struck.state, struck.target, struck.delay, struck.position),
        ("fighting", Some(arena.ids[0]), 0, [13.0, 0.0, 10.0])
    );
    assert_eq!(moves_of(&arena.messages(0).await, npc), []);
    arena.tick(10).await;
    assert_eq!(arena.brain(1).await.position, [13.0, 0.0, 10.0]);
    assert_eq!(moves_of(&arena.messages(0).await, npc), []);
    arena.stop().await;
}

/// The menus `npc_menu_of` tells apart: 1 to 3, each with one close choice.
const TYPED_MENUS: &str = "[[row]]\nid = 1\nchoices = [{ control = 'first', action = 'close' }]\n\
    [[row]]\nid = 2\nchoices = [{ control = 'first', action = 'close' }]\n\
    [[row]]\nid = 3\nchoices = [{ control = 'first', action = 'close' }]\n";

/// The `npc_type` of every `EntitySpawn` of `npc` among `messages`.
fn spawn_types(messages: &[ServerMessage], npc: EntityId) -> Vec<Option<u8>> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::EntitySpawn(spawn) if spawn.id == npc => Some(spawn.npc_type),
            _ => None,
        })
        .collect()
}

/// The menu player 0 gets on interacting with `npc`.
async fn npc_menu_of(arena: &mut Arena, npc: EntityId) -> Vec<u16> {
    arena.bots[0].interact(npc).unwrap();
    arena
        .messages(0)
        .await
        .into_iter()
        .filter_map(|message| match message {
            ServerMessage::NpcMenu(menu) if menu.npc == npc => Some(menu.menu),
            _ => None,
        })
        .collect()
}

/// Q-1749 (SVD-010, REF-020A): an NPC's assigned type reaches the players as
/// `EntitySpawn.npc_type` only when it differs from its template's `type`, and `Interact` routes
/// by it: an NPC of template 1 (type 7, menu 1) assigned type 11 opens menu 2, that of template
/// 2, the lowest-id template of type 11 (template 3 has menu 3). A typed adoption of the zone's
/// own spawn re-sends its spawn with the type, once, and routes it the same way, until its
/// respawn brings back the spawn's own type.
#[tokio::test]
async fn q_1749_an_assigned_npc_type_reaches_spawns_and_routes_interact() {
    let _timed = Timed::start("q_1749_npc_type");
    let content = ai()
        .part("npc", "corpse_time = 0.0\n")
        .templates(&rows(&[
            (1, "kind = 'npc'\ntype = 7\nnation = 2"),
            (2, "kind = 'npc'\ntype = 11\nnation = 2"),
            (3, "kind = 'npc'\ntype = 11\nnation = 2"),
        ]))
        .combat(&rows(&[
            (1, "aggression = 'peaceful'\nmenu = 1"),
            (2, "aggression = 'peaceful'\nmenu = 2"),
            (3, "aggression = 'peaceful'\nmenu = 3"),
        ]))
        .file("tables/npc_menus.toml", TYPED_MENUS)
        .zone(&format!("{}respawn = 0.25\n", spawns(&[(1, 5.0, 5.0)])));
    let mut arena = Arena::start(content, &[player("Talker", 4.0, 4.0)]).await;
    let zone_npc = arena.npcs[&1];
    arena.messages(0).await;

    let own = arena
        .harness
        .server()
        .spawn_npc_typed_for_test(WORLD, 1, 1, [5.0, 0.0, 4.0], 0.0, true, 7)
        .await
        .unwrap();
    let typed = arena
        .harness
        .server()
        .spawn_npc_typed_for_test(WORLD, 1, 1, [4.0, 0.0, 5.0], 0.0, true, 11)
        .await
        .unwrap();
    arena.tick(1).await;
    let seen = arena.messages(0).await;
    assert_eq!(spawn_types(&seen, own), [None]);
    assert_eq!(spawn_types(&seen, typed), [Some(11)]);
    assert_eq!(npc_menu_of(&mut arena, own).await, [1]);
    assert_eq!(npc_menu_of(&mut arena, typed).await, [2]);
    assert_eq!(npc_menu_of(&mut arena, zone_npc).await, [1]);

    // The zone's own spawn, adopted with type 11: its spawn again, with the type, and its menu.
    let (adopted, ..) = arena
        .harness
        .server()
        .adopt_zone_npc_typed_for_test(WORLD, 1, 1, 11)
        .await
        .unwrap();
    assert_eq!(adopted, zone_npc);
    assert_eq!(spawn_types(&arena.messages(0).await, zone_npc), [Some(11)]);
    assert_eq!(npc_menu_of(&mut arena, zone_npc).await, [2]);
    // Again with the same type: nothing is sent.
    arena
        .harness
        .server()
        .adopt_zone_npc_typed_for_test(WORLD, 1, 1, 11)
        .await
        .unwrap();
    assert!(spawn_types(&arena.messages(0).await, zone_npc).is_empty());

    // Released and killed, it respawns with its spawn's own type.
    arena
        .harness
        .server()
        .release_npc_for_test(WORLD, 1, zone_npc)
        .await
        .unwrap();
    arena.apply(Command::Kill(zone_npc)).await;
    arena.tick(HZ).await;
    assert_eq!(spawn_types(&arena.messages(0).await, zone_npc), [None]);
    assert_eq!(npc_menu_of(&mut arena, zone_npc).await, [1]);
    arena.stop().await;
}

/// Templates 1 (type 7, menu 1), 2 (type 11, menu 2) and 3 (type 11, menu 3), with
/// `spawns` as the zone's spawn rows and corpses gone at once.
fn typed_content(spawns: &str) -> Content {
    ai().part("npc", "corpse_time = 0.0\n")
        .templates(&rows(&[
            (1, "kind = 'npc'\ntype = 7\nnation = 2"),
            (2, "kind = 'npc'\ntype = 11\nnation = 2"),
            (3, "kind = 'npc'\ntype = 11\nnation = 2"),
        ]))
        .combat(&rows(&[
            (1, "aggression = 'peaceful'\nmenu = 1"),
            (2, "aggression = 'peaceful'\nmenu = 2"),
            (3, "aggression = 'peaceful'\nmenu = 3"),
        ]))
        .file("tables/npc_menus.toml", TYPED_MENUS)
        .zone(spawns)
}

/// A spawn row of template 1 at (x, z) with `type = npc_type`, respawning after 0.25 s.
fn typed_spawn(x: f32, z: f32, npc_type: u8) -> String {
    format!(
        "[[spawn]]\ntemplate = 1\nposition = [{x:?}, 0.0, {z:?}]\nheading = 0.0\nrespawn = 0.25\ntype = {npc_type}\n"
    )
}

/// SVD-010 (Q-1749): a spawn row's `type` is its copies' type. A player who comes into view
/// gets it in `EntitySpawn.npc_type`, absent where it is the template's own type; `Interact`
/// routes by it (type 11: template 2's menu 2); and the respawn keeps it.
#[tokio::test]
async fn svd_010_a_spawn_file_type_reaches_spawns_routes_interact_and_survives_respawn() {
    let _timed = Timed::start("svd_010_spawn_type");
    let zone = typed_spawn(5.0, 5.0, 11) + &typed_spawn(5.0, 4.0, 7);
    let mut arena = Arena::start(typed_content(&zone), &[player("Watcher", 4.0, 4.0)]).await;
    // The entry snapshot is the player's first view of both copies.
    let at = |z: f32| {
        let spawn = arena.entries[0]
            .npcs()
            .find(|spawn| spawn.position[2] == z)
            .unwrap();
        (spawn.id, spawn.npc_type)
    };
    let ((typed, typed_wire), (own, own_wire)) = (at(5.0), at(4.0));
    assert_eq!((typed_wire, own_wire), (Some(11), None));
    assert_eq!(npc_menu_of(&mut arena, typed).await, [2]);
    assert_eq!(npc_menu_of(&mut arena, own).await, [1]);

    arena.apply(Command::Kill(typed)).await;
    arena.tick(HZ).await;
    assert_eq!(spawn_types(&arena.messages(0).await, typed), [Some(11)]);
    assert_eq!(npc_menu_of(&mut arena, typed).await, [2]);
    arena.stop().await;
}

/// Q-1751: a type no template carries (162) is still the NPC's type on the wire, from the spawn
/// file and from both replay calls, which accept it; its `Interact` keeps the NPC's own routing
/// columns (template 1's menu 1).
#[tokio::test]
async fn q_1751_a_type_no_template_carries_is_sent_and_keeps_the_own_routing() {
    let _timed = Timed::start("q_1751_unknown_type");
    let zone = typed_spawn(5.0, 5.0, 162);
    let mut arena = Arena::start(typed_content(&zone), &[player("Watcher", 4.0, 4.0)]).await;
    let file = arena.entries[0].npcs().next().unwrap();
    let (file, file_wire) = (file.id, file.npc_type);
    assert_eq!(file_wire, Some(162));
    assert_eq!(npc_menu_of(&mut arena, file).await, [1]);

    let replay = arena
        .harness
        .server()
        .spawn_npc_typed_for_test(WORLD, 1, 1, [5.0, 0.0, 4.0], 0.0, true, 162)
        .await
        .unwrap();
    assert_eq!(spawn_types(&arena.messages(0).await, replay), [Some(162)]);
    assert_eq!(npc_menu_of(&mut arena, replay).await, [1]);

    // Adopted with type 11 it routes to menu 2; adopted with 162 again, its own menu and type.
    for (npc_type, menu) in [(11, 2), (162, 1)] {
        let (adopted, ..) = arena
            .harness
            .server()
            .adopt_zone_npc_typed_for_test(WORLD, 1, 1, npc_type)
            .await
            .unwrap();
        assert_eq!(adopted, file);
        assert_eq!(spawn_types(&arena.messages(0).await, file), [Some(npc_type)]);
        assert_eq!(npc_menu_of(&mut arena, file).await, [menu]);
    }
    arena.stop().await;
}
