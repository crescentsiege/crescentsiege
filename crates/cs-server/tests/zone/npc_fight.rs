use cs_bot::proto::{AttackKind, AttackResult, EntityAction};

use super::*;

const RULES: &str = include_str!("npc_fight.luau");

fn spawns(actors: &[(u32, f32, f32)]) -> String {
    actors
        .iter()
        .map(|(id, x, z)| {
            format!("[[spawn]]\ntemplate = {id}\nposition = [{x:.1}, 0.0, {z:.1}]\nheading = 0.0\n")
        })
        .collect()
}

async fn attacks(arena: &mut Arena, player: usize) -> Vec<AttackResult> {
    arena
        .messages(player)
        .await
        .into_iter()
        .filter_map(|msg| match msg {
            ServerMessage::AttackResult(hit) => Some(hit),
            _ => None,
        })
        .collect()
}

async fn actions(arena: &mut Arena) -> (Vec<EntityAction>, Vec<AttackResult>) {
    let mut actions = Vec::new();
    let mut attacks = Vec::new();
    for msg in arena.messages(0).await {
        match msg {
            ServerMessage::AttackResult(hit) => attacks.push(hit),
            ServerMessage::EntityAction(action) => actions.push(action),
            _ => {}
        }
    }
    (actions, attacks)
}

#[tokio::test]
async fn flagged_melee_npc_casts_in_the_outer_range() {
    let mut arena = Arena::start(
        Fixture {
            npcs: "cast_action = 17\n",
            rules: RULES,
            templates: "[[row]]\nid = 1\nnation = 2\nrun_speed = 0.0\n",
            combat: "
[[row]]
id = 1
aggression = 'aggressive'
search_range = 8.0
attack_range = 8.0
attack_interval = 0.6
cast_time = 0.3
flags = ['fight_in_range', 'ranged_in_outer_range']
",
            spawns: &spawns(&[(1, 10.0, 10.0)]),
            ..Default::default()
        },
        &[player("Target", 15.0, 10.0)],
    )
    .await;
    arena.advance(16).await;
    let (actions, hits) = actions(&mut arena).await;
    assert!(actions.iter().any(|action| action.action == 17));
    assert!(hits.iter().any(|hit| hit.kind == Some(AttackKind::Ranged)));
    assert!(hits.iter().all(|hit| hit.kind == Some(AttackKind::Ranged)));
    arena.stop().await;
}

#[tokio::test]
async fn t_wld_11_trace_strikes_and_fight_in_range_use_distinct_intervals() {
    let mut arena = Arena::start(
        Fixture {
            npcs: "step_time = 0.2\n",
            rules: RULES,
            templates: "
[[row]]
id = 1
kind = 'npc'
nation = 2
run_speed = 0.0
[[row]]
id = 2
nation = 2
run_speed = 0.0
",
            combat: "
[[row]]
id = 1
aggression = 'aggressive'
search_range = 8.0
attack_range = 8.0
attack_interval = 0.6
flags = ['strike_while_tracing']
[[row]]
id = 2
aggression = 'aggressive'
search_range = 8.0
attack_range = 8.0
attack_interval = 0.6
flags = ['fight_in_range']
",
            spawns: &spawns(&[(1, 10.0, 10.0), (2, 10.0, 12.0)]),
            ..Default::default()
        },
        &[player("Target", 15.0, 10.0)],
    )
    .await;
    let (tracer, fighter, target) = (arena.npcs[&1], arena.npcs[&2], arena.bots[0].1);
    for (tick, expected) in [
        (2, vec![]),
        (2, vec![]),
        (2, vec![tracer]),
        (2, vec![fighter]),
        (2, vec![tracer]),
        (2, vec![]),
        (2, vec![tracer]),
        (4, vec![tracer]),
        (2, vec![fighter]),
    ] {
        arena.advance(tick).await;
        let hits = attacks(&mut arena, 0).await;
        assert_eq!(hits.iter().map(|hit| hit.attacker).collect::<Vec<_>>(), expected);
        assert!(
            hits.iter()
                .all(|hit| { (hit.target, hit.kind, hit.damage) == (target, Some(AttackKind::Strike), 2) })
        );
    }
    assert_eq!(arena.brain(1).await.state, "tracing");
    assert_eq!(arena.brain(2).await.state, "fighting");
    arena.stop().await;
}

#[tokio::test]
async fn t_wld_11_ranged_cast_waits_rechecks_range_and_skips_dead_target() {
    let mut arena = Arena::start(
        Fixture {
            npcs: "cast_action = 17\nranged_reach = 1.5\n",
            rules: RULES,
            templates: "[[row]]\nid = 1\nnation = 2\n[[row]]\nid = 99\nnation = 2\n",
            combat: "
[[row]]
id = 1
aggression = 'aggressive'
attack_style = 'ranged'
search_range = 7.0
attack_range = 8.0
attack_interval = 0.6
cast_time = 0.3
flags = ['fight_in_range']
[[row]]
id = 99
aggression = 'peaceful'
",
            spawns: &spawns(&[(1, 10.0, 10.0), (99, 10.0, 12.0)]),
            ..Default::default()
        },
        &[player("Target", 11.0, 10.0), player("Witness", 19.0, 13.0)],
    )
    .await;
    let (caster, target) = (arena.npcs[&1], arena.bots[0].1);
    let cast = EntityAction {
        id: caster,
        action: 17,
        target: Some(target),
    };
    arena.advance(6).await;
    assert_eq!(actions(&mut arena).await, (vec![cast.clone()], vec![]));
    arena.bots[0]
        .0
        .move_input(input([11.6, 0.0, 10.0], 0, MoveMode::Run, None))
        .unwrap();
    arena.messages(0).await;
    arena.advance(4).await;
    assert!(attacks(&mut arena, 0).await.is_empty());
    assert!(
        arena.messages(1).await.into_iter().any(|msg| matches!(
            msg,
            ServerMessage::EntityMove(movement) if movement.id == target && movement.position[0] == 11.6
        )),
        "the target moved from reach result 1 to result 2 during the cast"
    );
    arena.advance(2).await;
    let hits = attacks(&mut arena, 0).await;
    assert_eq!(hits.len(), 1);
    assert_eq!(
        (hits[0].attacker, hits[0].target, hits[0].kind, hits[0].damage),
        (caster, target, Some(AttackKind::Ranged), 3)
    );
    arena.advance(6).await;
    assert_eq!(actions(&mut arena).await, (vec![cast], vec![]));

    arena
        .command(Command::NpcStrike {
            attacker: arena.npcs[&99],
            target,
            skill: None,
        })
        .await;
    arena.advance(6).await;
    let messages = arena.messages(1).await;
    assert!(
        messages
            .iter()
            .any(|msg| matches!(msg, ServerMessage::Death(death) if death.id == target))
    );
    assert_eq!(
        messages
            .iter()
            .filter(|msg| matches!(msg, ServerMessage::AttackResult(hit) if hit.attacker == caster))
            .count(),
        1,
        "only the cast that finished while the target was alive can hit"
    );
    // The target's death makes the caster give up at once (WLD-090, WLD-096, WLD-061). A ranged caster that never
    // left home has an empty return and stands again straight away.
    let brain = arena.brain(1).await;
    assert!(brain.target.is_none(), "the caster still targets the dead player");
    assert!(brain.returning || brain.state == "standing", "{}", brain.state);
    arena.stop().await;
}

#[tokio::test]
async fn t_wld_11_specials_filter_area_candidates_and_extend_attack_delay() {
    let mut arena = Arena::start(
        Fixture {
            rules: RULES,
            templates: "[[row]]\nid = 7\nnation = 2\n",
            combat: "
[[row]]
id = 7
aggression = 'aggressive'
search_range = 2.0
attack_range = 7.0
attack_interval = 0.4
",
            spawns: &spawns(&[(7, 10.0, 10.0)]),
            ..Default::default()
        },
        &[
            player("Primary", 11.0, 10.0),
            player("Secondary", 17.0, 10.0),
            player("Outside", 18.0, 10.0),
            Player {
                gm: true,
                ..player("Operator", 11.0, 11.0)
            },
            player("Protected", 12.0, 10.0),
            Player {
                dead: true,
                ..player("Dead", 13.0, 10.0)
            },
        ],
    )
    .await;
    let npc = arena.npcs[&7];
    let (primary, secondary) = (arena.bots[0].1, arena.bots[1].1);
    arena.command(Command::Protect(arena.bots[4].1, true)).await;
    arena.advance(6).await;
    let (start, hits) = actions(&mut arena).await;
    assert_eq!(
        start,
        [EntityAction {
            id: npc,
            action: 23,
            target: Some(primary)
        }]
    );
    assert_eq!(hits.iter().map(|hit| hit.target).collect::<Vec<_>>(), [primary]);
    assert_eq!(hits[0].kind, Some(AttackKind::Special));
    assert!((4..=6).contains(&hits[0].damage));
    assert_eq!(arena.brain(7).await.delay, 12);
    arena.advance(10).await;
    assert_eq!(actions(&mut arena).await, (vec![], vec![]));
    arena.advance(2).await;
    let (start, hits) = actions(&mut arena).await;
    assert_eq!(
        start,
        [EntityAction {
            id: npc,
            action: 24,
            target: None
        }]
    );
    assert!(primary < secondary);
    assert_eq!(
        hits.iter().map(|hit| hit.target).collect::<Vec<_>>(),
        [primary, secondary]
    );
    assert!(
        hits.iter()
            .all(|hit| hit.kind == Some(AttackKind::Special) && (4..=6).contains(&hit.damage))
    );
    assert_eq!(arena.brain(7).await.delay, 16);
    arena.advance(14).await;
    assert_eq!(actions(&mut arena).await, (vec![], vec![]));
    arena.advance(2).await;
    assert_eq!(actions(&mut arena).await.1.len(), 2);
    arena.stop().await;
}

#[tokio::test]
async fn t_wld_11_healer_ranks_health_ratio_breaks_ties_and_caps_hp() {
    let mut arena = Arena::start(
        Fixture {
            npcs: "heal_action = 18\nheal_threshold = 0.8\n",
            rules: RULES,
            templates: "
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
nation = 1
",
            combat: "
[[row]]
id = 1
aggression = 'peaceful'
flags = ['healer']
hp_max = 100
idle_time = 0.1
cast_time = 0.2
attack_interval = 0.4
attack_range = 4.0
[[row]]
id = 2
aggression = 'peaceful'
hp_max = 200
[[row]]
id = 3
aggression = 'peaceful'
hp_max = 50
[[row]]
id = 4
aggression = 'peaceful'
",
            spawns: &spawns(&[(1, 10.0, 10.0), (2, 11.0, 10.0), (3, 12.0, 10.0), (4, 13.0, 10.0)]),
            ..Default::default()
        },
        &[player("Witness", 9.0, 10.0)],
    )
    .await;
    for patient in [2, 3, 4] {
        arena.strike(0, patient).await;
    }
    assert_eq!(arena.damage(2).await.0, 80);
    assert_eq!(arena.damage(3).await.0, 20);
    assert_eq!(arena.damage(4).await.0, 20);
    arena.messages(0).await;
    let target = arena.npcs[&2];
    assert!(target < arena.npcs[&3]);
    let healer = arena.npcs[&1];

    arena.advance(2).await;
    assert_eq!(arena.brain(1).await.state, "healing");
    assert_eq!(
        actions(&mut arena).await,
        (
            vec![EntityAction {
                id: healer,
                action: 18,
                target: Some(target)
            }],
            vec![]
        )
    );
    arena.advance(2).await;
    assert_eq!(arena.damage(2).await.0, 80);
    arena.advance(2).await;
    assert_eq!(arena.damage(2).await.0, 200);
    assert_eq!(arena.damage(3).await.0, 20);
    assert_eq!(arena.damage(4).await.0, 20);
    let recovered = arena.brain(1).await;
    assert_eq!((recovered.state, recovered.delay), ("standing", 8));
    arena.advance(6).await;
    assert_eq!(actions(&mut arena).await, (vec![], vec![]));
    arena.advance(2).await;
    let (start, hits) = actions(&mut arena).await;
    assert!(hits.is_empty());
    assert_eq!(
        start,
        [EntityAction {
            id: healer,
            action: 18,
            target: Some(arena.npcs[&3])
        }]
    );
    arena.stop().await;
}

#[tokio::test]
async fn t_wld_11_stun_faints_a_live_npc_and_objects_never_react_or_fight() {
    let mut arena = Arena::start(
        Fixture {
            npcs: "cast_action = 17\n",
            rules: RULES,
            templates: "
[[row]]
id = 5
nation = 2
[[row]]
id = 6
nation = 2
[[row]]
id = 8
nation = 2
",
            combat: "
[[row]]
id = 5
aggression = 'aggressive'
attack_style = 'ranged'
attack_range = 3.0
search_range = 3.0
attack_interval = 0.6
cast_time = 0.2
[[row]]
id = 6
aggression = 'peaceful'
flags = ['object', 'healer']
search_range = 20.0
attack_range = 8.0
idle_time = 0.1
[[row]]
id = 8
aggression = 'peaceful'
flags = ['fight_in_range']
attack_range = 8.0
search_range = 20.0
",
            spawns: &spawns(&[(5, 10.0, 10.0), (6, 10.0, 11.0), (8, 10.0, 12.0)]),
            ..Default::default()
        },
        &[player("Target", 11.0, 10.0), player("Other", 14.0, 10.0)],
    )
    .await;
    let npc = arena.npcs[&5];
    let target = arena.bots[0].1;
    arena.advance(10).await;
    assert_eq!(attacks(&mut arena, 0).await[0].attacker, npc);
    arena.advance(8).await;
    let (casts, hits) = actions(&mut arena).await;
    assert_eq!(casts.len(), 1);
    assert!(hits.is_empty());
    for id in [5, 6, 8] {
        arena.strike(0, id).await;
    }
    arena.strike(1, 6).await;
    assert_eq!(arena.damage(6).await.0, 98);
    assert_eq!(arena.brain(6).await.target, None);
    assert_eq!(arena.brain(6).await.state, "standing");
    let brain = arena.brain(5).await;
    assert_eq!(
        (brain.state, brain.target, brain.delay),
        ("fainting", Some(target), 8)
    );
    arena.messages(0).await;
    arena.advance(6).await;
    assert_eq!(actions(&mut arena).await, (vec![], vec![]));
    assert_eq!(arena.brain(5).await.state, "fainting");
    arena.advance(2).await;
    assert_eq!(arena.brain(5).await.state, "standing");
    assert_eq!(arena.brain(5).await.target, Some(target));
    arena.advance(10).await;
    let hits = attacks(&mut arena, 0).await;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].attacker, npc);
    assert_eq!(arena.brain(8).await.state, "standing");
    arena.stop().await;
}

#[tokio::test]
async fn wld_071_and_073_guard_npc_targets_use_melee_or_configured_ranged_casts() {
    for (style, ranged_vs_npc, expected) in [
        ("melee", false, Some(AttackKind::Strike)),
        ("ranged", false, None),
        ("ranged", true, Some(AttackKind::Ranged)),
    ] {
        let mut arena = Arena::start(
            Fixture {
                npcs: &format!("cast_action = 17\nranged_vs_npc = {ranged_vs_npc}\n"),
                rules: RULES,
                templates: "[[row]]\nid = 1\nnation = 2\n[[row]]\nid = 2\nnation = 1\n",
                combat: &format!(
                    "
[[row]]
id = 1
aggression = 'aggressive'
attack_style = '{style}'
attack_range = 3.0
search_range = 4.0
flags = ['guard', 'ignore_players']
[[row]]
id = 2
aggression = 'peaceful'
"
                ),
                spawns: &spawns(&[(1, 10.0, 10.0), (2, 11.0, 10.0)]),
                ..Default::default()
            },
            &[player("Witness", 9.0, 10.0)],
        )
        .await;
        arena.advance(6).await;
        let (actions, hits) = actions(&mut arena).await;
        assert_eq!(actions.len(), usize::from(expected == Some(AttackKind::Ranged)));
        assert_eq!(hits.len(), usize::from(expected.is_some()));
        if let Some(hit) = hits.first() {
            assert_eq!((hit.kind, hit.target), (expected, arena.npcs[&2]));
            assert_eq!(hit.damage, if style == "melee" { 2 } else { 3 });
        }
        assert_eq!(arena.brain(1).await.target, Some(arena.npcs[&2]));
        arena.stop().await;
    }
}

#[tokio::test]
async fn wld_076_sleeping_npc_wakes_in_daylight() {
    let mut arena = Arena::start(
        Fixture {
            spawns: &spawns(&[(1, 10.0, 10.0)]),
            combat: "[[row]]\nid = 1\nidle_time = 0.1\n",
            ..Default::default()
        },
        &[Player {
            gm: true,
            ..player("Operator", 11.0, 10.0)
        }],
    )
    .await;
    arena.bots[0].0.gm_command("time 2").unwrap();
    arena.messages(0).await;
    arena.command(Command::SleepNpc(arena.npcs[&1])).await;
    arena.advance(6).await;
    assert_eq!(arena.brain(1).await.state, "sleeping");
    arena.bots[0].0.gm_command("time 12").unwrap();
    arena.messages(0).await;
    arena.advance(2).await;
    assert_eq!(arena.brain(1).await.state, "standing");
    assert_eq!(arena.brain(1).await.delay, 0);
    arena.stop().await;
}

#[tokio::test]
async fn wld_082_npc_ignore_gm_and_gm_damage_immunity_are_independent() {
    for (ignore, immune, expected) in [
        (true, false, None),
        (false, true, Some(0)),
        (false, false, Some(2)),
    ] {
        let mut arena = Arena::start(
            Fixture {
                npcs: &format!("ignore_gm = {ignore}\n"),
                combat_settings: &format!("gm_immune = {immune}\n"),
                combat: "[[row]]\nid = 1\naggression = 'aggressive'\nsearch_range = 3.0\n",
                rules: RULES,
                spawns: &spawns(&[(1, 10.0, 10.0)]),
                ..Default::default()
            },
            &[Player {
                gm: true,
                ..player("Operator", 11.0, 10.0)
            }],
        )
        .await;
        let id = arena.bots[0].1;
        arena.advance(6).await;
        assert_eq!(arena.brain(1).await.target, expected.map(|_| id));
        assert_eq!(
            attacks(&mut arena, 0)
                .await
                .iter()
                .map(|hit| hit.damage)
                .collect::<Vec<_>>(),
            expected.into_iter().collect::<Vec<_>>()
        );
        arena.stop().await;
    }
}

#[tokio::test]
async fn wld_111_invalid_action_and_heal_use_defaults_in_fighting_state() {
    let mut arena = Arena::start(
        Fixture {
            rules: RULES,
            templates: "[[row]]\nid = 8\nnation = 2\n",
            combat: "
[[row]]
id = 8
flags = ['healer']
attack_range = 3.0
attack_interval = 0.4
",
            spawns: &spawns(&[(8, 10.0, 10.0)]),
            ..Default::default()
        },
        &[player("Target", 11.0, 10.0)],
    )
    .await;
    let (healer, target) = (arena.npcs[&8], arena.bots[0].1);
    arena.strike(0, 8).await;
    assert_eq!(arena.brain(8).await.state, "fighting");
    assert_eq!(arena.damage(8).await.0, 50);
    arena.messages(0).await;
    arena.advance(2).await;
    assert_eq!(
        actions(&mut arena).await,
        (
            vec![EntityAction {
                id: healer,
                action: 0,
                target: Some(healer)
            }],
            vec![]
        )
    );
    assert_eq!(arena.damage(8).await.0, 60);
    assert_eq!(arena.brain(8).await.state, "fighting");

    // Remove healing eligibility by topping the NPC up through repeat casts.
    for expected in [70, 80, 90, 100] {
        arena.advance(8).await;
        assert_eq!(arena.damage(8).await.0, expected);
    }
    arena.messages(0).await;
    arena.advance(8).await;
    let (actions, hits) = actions(&mut arena).await;
    assert!(actions.is_empty());
    assert_eq!(hits.len(), 1);
    assert_eq!(
        (hits[0].target, hits[0].kind, hits[0].damage),
        (target, Some(AttackKind::Strike), 2)
    );
    assert_eq!(arena.brain(8).await.delay, 8);
    arena.stop().await;
}
