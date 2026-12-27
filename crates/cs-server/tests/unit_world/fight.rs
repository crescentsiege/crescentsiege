//! NPC actions: fighting, NPC targets, specials, ranged casts, healers, fainting, sleeping,
//! objects and NPC regeneration (specs/43 §6.7).

use cs_bot::proto::{AttackKind, AttackResult, EntityAction};

use super::npc::ai;
use super::*;

/// The rule script of the socket suite's NPC fights: plain strikes 2 hp, ranged ones 3, the
/// specials 23 and 24 of template 7, a stun on templates 5 and 6, a heal of 500.
const RULES: &str = include_str!("../zone/npc_fight.luau");

fn split(messages: Vec<ServerMessage>) -> (Vec<EntityAction>, Vec<AttackResult>) {
    let mut actions = Vec::new();
    let mut hits = Vec::new();
    for message in messages {
        match message {
            ServerMessage::AttackResult(hit) => hits.push(hit),
            ServerMessage::EntityAction(action) => actions.push(action),
            _ => {}
        }
    }
    (actions, hits)
}

/// WLD-070: in `fighting`, reach result 1, or 2 with `fight_in_range`, makes the NPC act and
/// sets its delay to `attack_interval`; `ranged_in_outer_range` acts ranged at result 2; an
/// unhandled 2 sends it to `tracing`; a lost target makes it give up.
#[tokio::test]
async fn wld_070_fighting_acts_by_reach_result_and_flags_then_gives_up_a_lost_target() {
    let _timed = Timed::start("wld_070");
    let still = "nation = 2\nrun_speed = 0.0";
    let ranged = "aggression = 'aggressive'\nsearch_range = 8.0\nattack_range = 8.0\nattack_interval = 0.6";
    let content = ai()
        .part("npc", "cast_action = 17\n")
        .rules(RULES)
        .templates(&rows(&[(1, still), (2, still), (3, still), (4, still)]))
        .combat(&rows(&[
            (1, ranged),
            (2, &format!("{ranged}\nflags = ['fight_in_range']")),
            (
                3,
                &format!("{ranged}\ncast_time = 0.3\nflags = ['fight_in_range', 'ranged_in_outer_range']"),
            ),
            (
                4,
                "aggression = 'aggressive'\nsearch_range = 2.0\nattack_interval = 0.6",
            ),
        ]))
        .zone(&spawns(&[
            (1, 10.0, 10.0),
            (2, 10.0, 12.0),
            (3, 10.0, 14.0),
            (4, 16.0, 12.0),
        ]));
    // 5 m from the first three (in range, beyond the 3 m melee reach) and 1 m from the fourth.
    let mut arena = Arena::start(content, &[player("Target", 15.0, 12.0)]).await;
    let target = arena.ids[0];
    arena.tick(16).await;
    let (actions, hits) = split(arena.messages(0).await);
    let by = |template: u32| -> Vec<Option<AttackKind>> {
        hits.iter()
            .filter(|hit| hit.attacker == arena.npcs[&template])
            .map(|hit| hit.kind)
            .collect()
    };
    // Result 2 without a flag: no fight, `tracing` (it cannot step, its run speed is 0).
    assert!(by(1).is_empty());
    assert_eq!(arena.brain(1).await.state, "tracing");
    // Result 2 with `fight_in_range`: melee strikes from range, 0.6 s apart.
    assert_eq!(by(2), [Some(AttackKind::Strike)]);
    let fighter = arena.brain(2).await;
    assert_eq!((fighter.state, fighter.delay), ("fighting", 12));
    // With `ranged_in_outer_range` too: the ranged action, shown and resolved as ranged.
    assert!(by(3).iter().all(|&kind| kind == Some(AttackKind::Ranged)) && !by(3).is_empty());
    assert!(
        actions
            .iter()
            .any(|action| action.id == arena.npcs[&3] && action.action == 17)
    );
    // Result 1: melee strikes in reach.
    assert_eq!(by(4), [Some(AttackKind::Strike)]);
    assert_eq!(arena.brain(4).await.delay, 12);
    assert!(hits.iter().all(|hit| hit.target == target));

    // The target is lost (it dies): every fighter gives up.
    arena.apply(Command::Kill(target)).await;
    arena.tick(12).await;
    for template in [2, 3, 4] {
        let brain = arena.brain(template).await;
        assert_eq!(brain.target, None, "template {template}");
        assert_ne!(brain.state, "fighting", "template {template}");
    }
    arena.stop().await;
}

/// WLD-071: an NPC whose action is melee fights an NPC target with melee strikes, in the same
/// states as against a player.
#[tokio::test]
async fn wld_071_guard_fights_an_npc_target_with_melee_strikes() {
    let _timed = Timed::start("wld_071");
    let content = ai()
        .rules(RULES)
        .templates(&rows(&[(1, "nation = 2"), (2, "nation = 1")]))
        .combat(&rows(&[
            (
                1,
                "aggression = 'aggressive'\nattack_range = 3.0\nsearch_range = 4.0\nattack_interval = 0.4\nflags = ['guard', 'ignore_players']",
            ),
            (2, "aggression = 'peaceful'"),
        ]))
        .zone(&spawns(&[(1, 10.0, 10.0), (2, 11.0, 10.0)]));
    let mut arena = Arena::start(content, &[player("Witness", 9.0, 10.0)]).await;
    let (guard, opponent) = (arena.npcs[&1], arena.npcs[&2]);
    arena.tick(2).await;
    assert_eq!(arena.brain(1).await.state, "attacking");
    arena.tick(4).await;
    let (actions, hits) = split(arena.messages(0).await);
    assert!(actions.is_empty());
    assert_eq!(hits.len(), 1);
    assert_eq!(
        (hits[0].attacker, hits[0].target, hits[0].kind, hits[0].damage),
        (guard, opponent, Some(AttackKind::Strike), 2)
    );
    let brain = arena.brain(1).await;
    assert_eq!(
        (brain.state, brain.target, brain.delay),
        ("fighting", Some(opponent), 8)
    );
    assert_eq!(arena.vitals(2).await.hp, 98);
    arena.stop().await;
}

/// WLD-050: a reaction set during a think, with delay 0, waits for the next think. The guard
/// strikes in its think; the NPC it strikes, which thinks later in the same pass, takes the
/// fight with delay 0 and does not act on it until the following think.
#[tokio::test]
async fn wld_050_a_delay_of_0_set_in_a_think_acts_at_the_next_think() {
    let _timed = Timed::start("wld_050_next_think");
    let content = ai()
        .rules(RULES)
        .templates(&rows(&[(1, "nation = 2"), (2, "nation = 1")]))
        .combat(&rows(&[
            (
                1,
                "aggression = 'aggressive'\nattack_range = 3.0\nsearch_range = 4.0\nattack_interval = 0.4\nflags = ['guard', 'ignore_players']",
            ),
            (2, "attack_range = 3.0\nattack_interval = 0.4"),
        ]))
        .zone(&spawns(&[(1, 10.0, 10.0), (2, 11.0, 10.0)]));
    let arena = Arena::start(content, &[player("Witness", 9.0, 10.0)]).await;
    let guard = arena.npcs[&1];
    let mut ticks = 0;
    let struck = loop {
        assert!(ticks < 4 * HZ, "the guard never struck");
        arena.tick(1).await;
        ticks += 1;
        let brain = arena.brain(2).await;
        if brain.target.is_some() {
            break brain;
        }
    };
    assert_eq!(
        (struck.state, struck.target, struck.delay),
        ("fighting", Some(guard), 0)
    );
    assert_eq!(arena.vitals(1).await.hp, 100);
    arena.stop().await;
}

/// WLD-056, WLD-060 (Q-1561): an NPC's own chase and reach keep its `body_radius`; its
/// `reach_radius` is only what players' strikes measure to. A player at (15, 0, 12) is 5.39 m
/// from two still monsters with 8 m attack range: template 1 (`body_radius` 0.5, `reach_radius`
/// 4) is in range but not in melee reach (3 + 0.5), so it traces and never strikes; template 2
/// (`body_radius` 4, no `reach_radius`) is in reach (3 + 4) and strikes. Template 3 (`body_radius`
/// 0.5, `reach_radius` 6) starts 10 m away, chases to `npc.chase_gap` (2) + 0.5 m, not 2 + 6, and
/// strikes from there.
#[tokio::test]
async fn wld_060_q_1561_npc_chase_and_reach_keep_the_body_radius() {
    let _timed = Timed::start("wld_060_q_1561");
    let still = "nation = 2\nrun_speed = 0.0";
    let fighter = "aggression = 'aggressive'\nsearch_range = 12.0\nattack_range = 8.0\nattack_interval = 0.6";
    let content = ai()
        .rules(RULES)
        .templates(&rows(&[
            (1, &format!("{still}\nbody_radius = 0.5\nreach_radius = 4.0")),
            (2, &format!("{still}\nbody_radius = 4.0")),
            (3, "nation = 2\nbody_radius = 0.5\nreach_radius = 6.0"),
        ]))
        .combat(&rows(&[(1, fighter), (2, fighter), (3, fighter)]))
        .zone(&spawns(&[(1, 10.0, 10.0), (2, 10.0, 14.0), (3, 15.0, 22.0)]));
    let content =
        super::combat::with_reach_radius(content, &["looks", "interest", "combat", "regen", "wander"]);
    let mut arena = Arena::start(content, &[player("Target", 15.0, 12.0)]).await;
    arena.tick(80).await;
    let (_, hits) = split(arena.messages(0).await);
    let by = |template: u32| {
        hits.iter()
            .filter(|hit| hit.attacker == arena.npcs[&template])
            .count()
    };
    assert_eq!(by(1), 0);
    assert_eq!(arena.brain(1).await.state, "tracing");
    assert!(by(2) > 0);
    assert!(by(3) > 0);
    let [x, _, z] = arena.brain(3).await.position;
    let distance = (x - 15.0).hypot(z - 12.0);
    assert!(distance < 3.5, "template 3 stopped {distance} m away");
    arena.stop().await;
}

/// WLD-072: before each melee strike on a player the rule `npc_action` chooses a strike or a
/// special: its action number is shown with `EntityAction`, it resolves through `damage` with
/// kind `special` on the target, or on every candidate player within `attack_range` for an
/// area one, and it adds its extra delay.
#[tokio::test]
async fn wld_072_npc_action_special_and_area_special_hit_candidates_and_add_their_delay() {
    let _timed = Timed::start("wld_072");
    let content = ai()
        .rules(RULES)
        .templates(&rows(&[(7, "nation = 2")]))
        .combat(&rows(&[(
            7,
            "aggression = 'aggressive'\nsearch_range = 2.0\nattack_range = 7.0\nattack_interval = 0.4",
        )]))
        .zone(&spawns(&[(7, 10.0, 10.0)]));
    let mut arena = Arena::start(
        content,
        &[
            player("Primary", 11.0, 10.0),
            player("Secondary", 17.0, 10.0),
            player("Outside", 18.0, 10.0),
            player("Protected", 12.0, 10.0),
        ],
    )
    .await;
    let npc = arena.npcs[&7];
    let (primary, secondary) = (arena.ids[0], arena.ids[1]);
    arena.apply(Command::Protect(arena.ids[3], true)).await;

    // The target at full hp: the rule answers special 23 with 0.2 s more delay.
    arena.tick(6).await;
    let (shown, hits) = split(arena.messages(0).await);
    assert_eq!(
        shown,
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
    arena.tick(10).await;
    assert_eq!(split(arena.messages(0).await), (vec![], vec![]));

    // The target hurt: area special 24 with 0.4 s more, on every candidate within 7 m: not the
    // protected player 2 m away, not the one 8 m away.
    arena.tick(2).await;
    let (shown, hits) = split(arena.messages(0).await);
    assert_eq!(
        shown,
        [EntityAction {
            id: npc,
            action: 24,
            target: None
        }]
    );
    assert_eq!(
        hits.iter().map(|hit| hit.target).collect::<Vec<_>>(),
        [primary, secondary]
    );
    assert!(
        hits.iter()
            .all(|hit| hit.kind == Some(AttackKind::Special) && (4..=6).contains(&hit.damage))
    );
    assert_eq!(arena.brain(7).await.delay, 16);
    arena.stop().await;
}

/// WLD-073: a ranged action sends `EntityAction` (`npc.cast_action`) and resolves a `ranged`
/// strike after `cast_time` if the target is still alive and in range; with
/// `npc.ranged_vs_npc` off it does nothing against an NPC target.
#[tokio::test]
async fn wld_073_ranged_action_shows_the_cast_resolves_after_cast_time_and_skips_the_dead() {
    let _timed = Timed::start("wld_073");
    let caster = "aggression = 'aggressive'\nattack_style = 'ranged'\nattack_range = 8.0\nattack_interval = 0.6\ncast_time = 0.3";
    let content = ai()
        .part(
            "npc",
            "cast_action = 17\nranged_reach = 1.5\nranged_vs_npc = false\n",
        )
        .rules(RULES)
        .templates(&rows(&[
            (1, "nation = 2"),
            (2, "nation = 3\nrun_speed = 0.0"),
            (3, "nation = 1"),
        ]))
        .combat(&rows(&[
            (
                1,
                &format!("{caster}\nsearch_range = 7.0\nflags = ['fight_in_range']"),
            ),
            (
                2,
                &format!(
                    "{caster}\nsearch_range = 4.0\nflags = ['fight_in_range', 'guard', 'ignore_players']"
                ),
            ),
            (3, "aggression = 'peaceful'"),
        ]))
        .zone(&spawns(&[(1, 10.0, 10.0), (2, 30.0, 10.0), (3, 31.0, 10.0)]));
    let mut arena = Arena::start(
        content,
        &[player("Target", 11.0, 10.0), player("Witness", 19.0, 13.0)],
    )
    .await;
    let (npc, guard, target) = (arena.npcs[&1], arena.npcs[&2], arena.ids[0]);
    let cast = EntityAction {
        id: npc,
        action: 17,
        target: Some(target),
    };
    let of_caster = |(actions, hits): (Vec<EntityAction>, Vec<AttackResult>)| {
        (
            actions.into_iter().filter(|a| a.id == npc).collect::<Vec<_>>(),
            hits.into_iter().filter(|h| h.attacker == npc).collect::<Vec<_>>(),
        )
    };
    // Found at tick 2, fighting at 4, the cast shown at 6: nothing resolves before 0.3 s more.
    arena.tick(6).await;
    assert_eq!(
        of_caster(split(arena.messages(0).await)),
        (vec![cast.clone()], vec![])
    );
    arena.tick(5).await;
    assert_eq!(of_caster(split(arena.messages(0).await)), (vec![], vec![]));
    arena.tick(1).await;
    let (_, hits) = of_caster(split(arena.messages(0).await));
    assert_eq!(hits.len(), 1);
    assert_eq!(
        (hits[0].target, hits[0].kind, hits[0].damage),
        (target, Some(AttackKind::Ranged), 3)
    );

    // The next cast starts one attack interval after the first; the target dies during it.
    arena.tick(6).await;
    assert_eq!(of_caster(split(arena.messages(0).await)), (vec![cast], vec![]));
    arena.messages(1).await;
    arena.apply(Command::Kill(target)).await;
    arena.tick(12).await;
    let seen = arena.messages(1).await;
    assert!(
        seen.iter()
            .any(|message| matches!(message, ServerMessage::Death(death) if death.id == target))
    );
    assert_eq!(of_caster(split(seen.clone())), (vec![], vec![]));

    // The guard has an NPC target in range and, with `ranged_vs_npc` off, never acts on it.
    assert_eq!(arena.brain(2).await.target, Some(arena.npcs[&3]));
    let (actions, hits) = split(seen);
    assert!(actions.iter().all(|action| action.id != guard));
    assert!(hits.iter().all(|hit| hit.attacker != guard));
    assert_eq!(arena.vitals(3).await.hp, 100);
    arena.stop().await;
}

/// WLD-074: a healer whose delay ends looks for the most hurt live NPC of its nation within
/// its attack range at or under `npc.heal_threshold`, shows `npc.heal_action`, and after
/// `cast_time` the patient gains what `npc_heal` gives, capped at its `hp_max`; the healer then
/// returns to its state with delay `attack_interval`.
#[tokio::test]
async fn wld_074_healer_picks_the_most_hurt_ally_heals_after_cast_time_and_caps_at_hp_max() {
    let _timed = Timed::start("wld_074");
    let content = ai()
        .part("npc", "heal_action = 18\nheal_threshold = 0.8\n")
        .rules(RULES)
        .templates(&rows(&[(1, "nation = 2"), (2, "nation = 2"), (3, "nation = 2"), (4, "nation = 1")]))
        .combat(&rows(&[
            (
                1,
                "aggression = 'peaceful'\nflags = ['healer']\nhp_max = 100\nidle_time = 0.1\ncast_time = 0.2\nattack_interval = 0.4\nattack_range = 4.0",
            ),
            (2, "aggression = 'peaceful'\nhp_max = 200"),
            (3, "aggression = 'peaceful'\nhp_max = 50"),
            (4, "aggression = 'peaceful'"),
        ]))
        .zone(&spawns(&[(1, 10.0, 10.0), (2, 11.0, 10.0), (3, 12.0, 10.0), (4, 13.0, 10.0)]));
    let mut arena = Arena::start(content, &[player("Witness", 9.0, 10.0)]).await;
    // The script takes 60 % of templates 2 and 3 and 80 hp of template 4 (another nation).
    for patient in [2, 3, 4] {
        arena.strike(0, patient).await;
    }
    let hp = async |arena: &Arena| {
        [
            arena.vitals(2).await.hp,
            arena.vitals(3).await.hp,
            arena.vitals(4).await.hp,
        ]
    };
    assert_eq!(hp(&arena).await, [80, 20, 20]);
    arena.messages(0).await;
    let (healer, first, second) = (arena.npcs[&1], arena.npcs[&2], arena.npcs[&3]);
    assert!(first < second);

    // Both allies are at 40 %: the smaller `EntityId` is the patient.
    arena.tick(2).await;
    assert_eq!(arena.brain(1).await.state, "healing");
    assert_eq!(
        split(arena.messages(0).await),
        (
            vec![EntityAction {
                id: healer,
                action: 18,
                target: Some(first)
            }],
            vec![]
        )
    );
    arena.tick(2).await;
    assert_eq!(hp(&arena).await, [80, 20, 20]);
    // 0.2 s after the action: +500 capped at 200; nobody else gains.
    arena.tick(2).await;
    assert_eq!(hp(&arena).await, [200, 20, 20]);
    let after = arena.brain(1).await;
    assert_eq!((after.state, after.delay), ("standing", 8));
    // One attack interval later it heals the other ally, never the NPC of another nation.
    arena.tick(8).await;
    let (shown, _) = split(arena.messages(0).await);
    assert_eq!(
        shown,
        [EntityAction {
            id: healer,
            action: 18,
            target: Some(second)
        }]
    );
    arena.stop().await;
}

/// WLD-075: a strike whose `damage` result has `stun` > 0 makes a live NPC faint for that
/// time: it does not act, keeps its target, and stands with delay 0 when the time ends.
#[tokio::test]
async fn wld_075_stun_result_faints_the_npc_for_its_time_and_it_keeps_its_target() {
    let _timed = Timed::start("wld_075");
    let content = ai()
        .rules(RULES)
        .templates(&rows(&[(5, "nation = 2")]))
        .combat(&rows(&[(
            5,
            "aggression = 'aggressive'\nattack_range = 3.0\nsearch_range = 3.0\nattack_interval = 0.6",
        )]))
        .zone(&spawns(&[(5, 10.0, 10.0)]));
    let mut arena = Arena::start(content, &[player("Target", 11.0, 10.0)]).await;
    let (npc, target) = (arena.npcs[&5], arena.ids[0]);
    arena.tick(6).await;
    let (_, hits) = split(arena.messages(0).await);
    assert_eq!(hits.iter().map(|hit| hit.attacker).collect::<Vec<_>>(), [npc]);

    // The script stuns template 5 for 0.4 s.
    arena.strike(0, 5).await;
    let brain = arena.brain(5).await;
    assert_eq!(
        (brain.state, brain.target, brain.delay),
        ("fainting", Some(target), 8)
    );
    arena.messages(0).await;
    // Its next strike was due at tick 18: fainting until tick 14, it does not act.
    arena.tick(7).await;
    assert_eq!(arena.brain(5).await.state, "fainting");
    arena.tick(1).await;
    let woke = arena.brain(5).await;
    assert_eq!(
        (woke.state, woke.target, woke.delay),
        ("standing", Some(target), 0)
    );
    assert_eq!(split(arena.messages(0).await), (vec![], vec![]));
    // Standing with its target, it fights on.
    arena.tick(6).await;
    let (_, hits) = split(arena.messages(0).await);
    assert!(hits.iter().any(|hit| hit.attacker == npc));
    arena.stop().await;
}

/// WLD-076: a sleeping NPC stays asleep at night and wakes, `standing` with delay 0, when the
/// zone's time of day is between `npc.day_start` and `npc.day_end`.
#[tokio::test]
async fn wld_076_sleeping_npc_stays_asleep_at_night_and_wakes_in_daytime() {
    let _timed = Timed::start("wld_076");
    let content = ai()
        .templates(&rows(&[(1, "nation = 2")]))
        .combat(&rows(&[(1, "idle_time = 0.1")]))
        .zone(&spawns(&[(1, 10.0, 10.0)]));
    let mut arena = Arena::start(content, &[player("Operator", 11.0, 10.0).gm()]).await;
    arena.gm(0, "time 2").await;
    arena.apply(Command::SleepNpc(arena.npcs[&1])).await;
    arena.tick(6).await;
    assert_eq!(arena.brain(1).await.state, "sleeping");
    arena.gm(0, "time 12").await;
    arena.tick(2).await;
    let woke = arena.brain(1).await;
    assert_eq!((woke.state, woke.delay), ("standing", 0));
    arena.stop().await;
}

/// WLD-076: a day that runs past midnight (`day_start` above `day_end`) wakes a sleeping NPC
/// from `day_start` through `day_end`, and not in the hours between.
#[tokio::test]
async fn wld_076_a_day_past_midnight_wakes_from_day_start_through_day_end() {
    let _timed = Timed::start("wld_076_wrapped");
    for (hour, woken) in [
        (12, false),
        (19, false),
        (20, true),
        (22, true),
        (4, true),
        (5, false),
    ] {
        let content = ai()
            .part("npc", "day_start = 20.0\nday_end = 4.0\n")
            .templates(&rows(&[(1, "nation = 2")]))
            .combat(&rows(&[(1, "idle_time = 0.1")]))
            .zone(&spawns(&[(1, 10.0, 10.0)]));
        let mut arena = Arena::start(content, &[player("Operator", 11.0, 10.0).gm()]).await;
        arena.gm(0, &format!("time {hour}")).await;
        arena.apply(Command::SleepNpc(arena.npcs[&1])).await;
        arena.tick(6).await;
        let state = arena.brain(1).await.state;
        assert_eq!(state != "sleeping", woken, "hour {hour}: {state}");
        arena.stop().await;
    }
}

/// WLD-077: an NPC with the `object` flag never fights, reacts or takes a target, a stun does
/// not make it faint, and it moves only along its path.
#[tokio::test]
async fn wld_077_object_npc_never_reacts_fights_or_faints_and_walks_only_its_path() {
    let _timed = Timed::start("wld_077");
    let content = ai()
        .rules(RULES)
        .templates(&rows(&[(6, "nation = 2\nwalk_speed = 2.0")]))
        .combat(&rows(&[(
            6,
            "aggression = 'peaceful'\nflags = ['object', 'healer']\nsearch_range = 20.0\nattack_range = 8.0\nidle_time = 0.1",
        )]))
        .zone(
            "
[[spawn]]
template = 6
position = [10.0, 0.0, 10.0]
heading = 0.0
move = 'path_loop'
path = [[13.0, 10.0], [10.0, 10.0]]
",
        );
    let mut arena = Arena::start(content, &[player("Striker", 10.0, 11.0)]).await;
    let object = arena.npcs[&6];
    // The script's strike on template 6 carries a 0.4 s stun.
    arena.strike(0, 6).await;
    let struck = arena.brain(6).await;
    assert_eq!((struck.state, struck.target), ("standing", None));
    assert_eq!(arena.vitals(6).await.hp, 99);
    arena.tick(2 * HZ).await;
    let messages = arena.messages(0).await;
    // It walked its path meanwhile, and nothing else: no strike, no heal action, no target.
    let path: Vec<_> = messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::EntityMove(movement) if movement.id == object => Some(movement.position),
            _ => None,
        })
        .collect();
    assert_eq!(path.first(), Some(&[13.0, 0.0, 10.0]));
    let (actions, hits) = split(messages);
    assert!(actions.is_empty() && hits.iter().all(|hit| hit.attacker != object));
    assert_eq!(arena.brain(6).await.target, None);
    arena.stop().await;
}

/// WLD-078: every `regen.npc_interval` each live NPC below a maximum gains what the rule
/// `regen` gives, capped at the maxima.
#[tokio::test]
async fn wld_078_npc_regeneration_adds_the_rule_amounts_each_interval_up_to_the_maxima() {
    let _timed = Timed::start("wld_078");
    let content = ai()
        .part("regen", "interval = 60.0\nnpc_interval = 0.25\n")
        .rules(
            r#"
return {
    hit_chance = function() return "normal" end,
    damage = function(_, target)
        local hp = if target.template.id == 1 then 30 else 2
        return {hp = hp, mp = 5, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    regen = function(entity)
        assert(entity.kind == "monster")
        return {hp = 3, mp = 1}
    end,
}
"#,
        )
        .templates(&rows(&[(1, "nation = 2"), (2, "nation = 2")]))
        .combat(&rows(&[
            (1, "aggression = 'peaceful'\nmp_max = 10"),
            (2, "aggression = 'peaceful'\nmp_max = 10"),
        ]))
        .zone(&spawns(&[(1, 10.0, 10.0), (2, 10.0, 12.0)]));
    let arena = Arena::start(content, &[player("Striker", 11.0, 11.0)]).await;
    let vitals = async |arena: &Arena, template| {
        let vitals = arena.vitals(template).await;
        (vitals.hp, vitals.mp)
    };
    arena.strike(0, 1).await;
    arena.strike(0, 2).await;
    assert_eq!(vitals(&arena, 1).await, (70, 5));
    assert_eq!(vitals(&arena, 2).await, (98, 5));
    // 0.25 s is five ticks: nothing before the fifth.
    arena.tick(4).await;
    assert_eq!(vitals(&arena, 1).await, (70, 5));
    arena.tick(1).await;
    assert_eq!(vitals(&arena, 1).await, (73, 6));
    assert_eq!(vitals(&arena, 2).await, (100, 6));
    arena.tick(5).await;
    assert_eq!(vitals(&arena, 1).await, (76, 7));
    assert_eq!(vitals(&arena, 2).await, (100, 7));
    // Three more intervals fill the mana; hp goes on.
    arena.tick(20).await;
    assert_eq!(vitals(&arena, 1).await, (88, 10));
    assert_eq!(vitals(&arena, 2).await, (100, 10));
    arena.stop().await;
}

/// WLD-071 with WLD-072: the rule `npc_action` chooses before a melee strike against a player
/// only. A guard fighting an NPC target strikes it plainly even when the rule would answer a
/// special for that target (template 7 at its target's full hp: special 23).
#[tokio::test]
async fn wld_071_072_an_npc_target_takes_plain_strikes_whatever_npc_action_answers() {
    let _timed = Timed::start("wld_071_072_npc_target");
    let rules = RULES.replacen(
        r#"assert(npc.state == "fighting" and target.kind == "player")"#,
        r#"assert(npc.state == "fighting")"#,
        1,
    );
    assert_ne!(rules, RULES);
    let content = ai()
        .rules(&rules)
        .templates(&rows(&[(7, "nation = 2"), (2, "nation = 1")]))
        .combat(&rows(&[
            (
                7,
                "aggression = 'aggressive'\nattack_range = 3.0\nsearch_range = 4.0\nattack_interval = 0.4\nflags = ['guard', 'ignore_players']",
            ),
            (2, "aggression = 'peaceful'"),
        ]))
        .zone(&spawns(&[(7, 10.0, 10.0), (2, 11.0, 10.0)]));
    let mut arena = Arena::start(content, &[player("Witness", 9.0, 10.0)]).await;
    let (guard, opponent) = (arena.npcs[&7], arena.npcs[&2]);
    arena.tick(6).await;
    let (actions, hits) = split(arena.messages(0).await);
    assert!(actions.is_empty(), "{actions:?}");
    assert_eq!(hits.len(), 1);
    assert_eq!(
        (hits[0].attacker, hits[0].target, hits[0].kind, hits[0].damage),
        (guard, opponent, Some(AttackKind::Strike), 2)
    );
    arena.stop().await;
}

/// WLD-074: only an NPC with the `healer` flag heals, and only an ally whose hp is at most
/// `npc.heal_threshold` × `hp_max`. A healer whose allies in range (and itself) are at full hp
/// shows nothing; an NPC without the flag beside a hurt ally (at 40 %) shows nothing either, and
/// the ally's hp stays.
#[tokio::test]
async fn wld_074_only_a_healer_heals_and_only_an_ally_under_the_threshold() {
    let _timed = Timed::start("wld_074_who_heals");
    let content = ai()
        .rules(RULES)
        .templates(&rows(&[
            (1, "nation = 2"),
            (5, "nation = 2"),
            (9, "nation = 2"),
            (2, "nation = 2\nrun_speed = 0.0"),
        ]))
        .combat(&rows(&[
            (
                1,
                "aggression = 'peaceful'\nflags = ['healer']\nhp_max = 100\nidle_time = 0.1\ncast_time = 0.2\nattack_interval = 0.4\nattack_range = 3.0",
            ),
            (5, "aggression = 'peaceful'\nhp_max = 100"),
            (
                9,
                "aggression = 'peaceful'\nhp_max = 100\nidle_time = 0.1\ncast_time = 0.2\nattack_interval = 0.4\nattack_range = 3.0",
            ),
            (2, "aggression = 'peaceful'\nhp_max = 200"),
        ]))
        .zone(&spawns(&[(1, 10.0, 10.0), (5, 11.0, 10.0), (9, 20.0, 10.0), (2, 21.0, 10.0)]));
    let mut arena = Arena::start(content, &[player("Witness", 25.0, 10.0)]).await;
    // The script takes 60 % of template 2: 80 of 200 hp left.
    arena.strike(0, 2).await;
    assert_eq!(arena.vitals(2).await.hp, 80);
    arena.messages(0).await;
    arena.tick(10).await;
    let (actions, _) = split(arena.messages(0).await);
    assert!(actions.is_empty(), "{actions:?}");
    assert_eq!(arena.vitals(2).await.hp, 80);
    arena.stop().await;
}

/// WLD-074: the patient is the ally with the lowest hp / `hp_max` (not the most hp missing),
/// whichever `EntityId` is smaller: of an ally at 3 of 5 hp and one at 1 of 2, the healer heals
/// the one at 1 of 2, in either spawn order. The heal that changes its hp percentage is sent to
/// the viewers as `EntityState` (50 % to 100 %), as the other hp changes outside strikes are.
#[tokio::test]
async fn wld_074_the_lowest_hp_share_is_healed_first_and_the_heal_is_sent() {
    let _timed = Timed::start("wld_074_patient_share");
    let rules = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function(attacker, target)
        local hp = 0
        if attacker.kind == "player" then hp = math.floor(target.hp_max / 2) end
        return {hp = hp, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    npc_heal = function() return 1 end,
}
"#;
    for larger_first in [true, false] {
        let order = if larger_first { [2, 3] } else { [3, 2] };
        let content = ai()
            .rules(rules)
            .templates(&rows(&[
                (1, "nation = 2"),
                (2, "nation = 2\nrun_speed = 0.0"),
                (3, "nation = 2\nrun_speed = 0.0"),
            ]))
            .combat(&rows(&[
                (
                    1,
                    "aggression = 'peaceful'\nflags = ['healer']\nhp_max = 100\nidle_time = 0.1\ncast_time = 0.2\nattack_interval = 0.4\nattack_range = 4.0",
                ),
                (2, "aggression = 'peaceful'\nhp_max = 5"),
                (3, "aggression = 'peaceful'\nhp_max = 2"),
            ]))
            .zone(&spawns(&[(1, 10.0, 10.0), (order[0], 11.0, 10.0), (order[1], 12.0, 10.0)]));
        let mut arena = Arena::start(content, &[player("Witness", 9.0, 10.0)]).await;
        let (healer, larger, smaller) = (arena.npcs[&1], arena.npcs[&2], arena.npcs[&3]);
        assert_eq!(larger < smaller, larger_first);
        for patient in [2, 3] {
            arena.strike(0, patient).await;
        }
        assert_eq!((arena.vitals(2).await.hp, arena.vitals(3).await.hp), (3, 1));
        arena.messages(0).await;
        arena.tick(8).await;
        let messages = arena.messages(0).await;
        let shown: Vec<_> = messages
            .iter()
            .filter_map(|message| match message {
                ServerMessage::EntityAction(action) if action.id == healer => Some(action.target),
                _ => None,
            })
            .collect();
        assert_eq!(
            shown.first(),
            Some(&Some(smaller)),
            "larger first: {larger_first}"
        );
        assert_eq!(arena.vitals(3).await.hp, 2);
        assert!(
            messages
                .iter()
                .any(|message| matches!(message, ServerMessage::EntityState(state)
                    if state.id == smaller && state.hp_pct == 100)),
            "larger first: {larger_first}"
        );
        arena.stop().await;
    }
}

/// WLD-052 with WLD-071 and WLD-073 (Q-2371): a tracing strike is a plain strike, not a ranged
/// action, so with `npc.ranged_vs_npc` off an NPC with `strike_while_tracing` strikes its NPC
/// target once per tracing step at reach result 2 whether its attack style is melee or ranged.
/// A ranged NPC with `fight_in_range` at the same distance takes WLD-073's ranged action instead,
/// and that one still does nothing against its NPC target.
#[tokio::test]
async fn wld_052_071_073_q_2371_tracing_strikes_land_on_npc_targets_ranged_actions_do_not() {
    let _timed = Timed::start("wld_052_071_tracer");
    let fighter = "aggression = 'aggressive'\nsearch_range = 8.0\nattack_range = 8.0\nattack_interval = 0.6";
    let still = "nation = 2\nrun_speed = 0.0";
    let opponent = "nation = 1\nrun_speed = 0.0";
    let content = ai()
        .part(
            "npc",
            "step_time = 0.2\nranged_vs_npc = false\ncast_action = 17\nranged_reach = 1.5\n",
        )
        .rules(RULES)
        .templates(&rows(&[
            (1, still),
            (2, opponent),
            (3, still),
            (4, opponent),
            (5, still),
            (6, opponent),
        ]))
        .combat(&rows(&[
            (
                1,
                &format!("{fighter}\nflags = ['guard', 'ignore_players', 'strike_while_tracing']"),
            ),
            (2, "aggression = 'peaceful'"),
            (
                3,
                &format!(
                    "{fighter}\nattack_style = 'ranged'\nflags = ['guard', 'ignore_players', 'strike_while_tracing']"
                ),
            ),
            (4, "aggression = 'peaceful'"),
            (
                5,
                &format!(
                    "{fighter}\nattack_style = 'ranged'\ncast_time = 0.2\nflags = ['guard', 'ignore_players', 'fight_in_range']"
                ),
            ),
            (6, "aggression = 'peaceful'"),
        ]))
        // Three pairs 5 m apart (reach result 2 for each), 15 m between pairs.
        .zone(&spawns(&[
            (1, 10.0, 10.0),
            (2, 15.0, 10.0),
            (3, 10.0, 25.0),
            (4, 15.0, 25.0),
            (5, 10.0, 40.0),
            (6, 15.0, 40.0),
        ]));
    let mut arena = Arena::start(content, &[player("Witness", 12.0, 27.0)]).await;
    arena.tick(16).await;
    let (actions, hits) = split(arena.messages(0).await);
    for (tracer, opponent) in [(1, 2), (3, 4)] {
        let (tracer, opponent) = (arena.npcs[&tracer], arena.npcs[&opponent]);
        let of_tracer: Vec<_> = hits.iter().filter(|hit| hit.attacker == tracer).collect();
        assert!(!of_tracer.is_empty(), "{tracer}: {hits:?}");
        assert!(
            of_tracer
                .iter()
                .all(|hit| (hit.target, hit.kind, hit.damage) == (opponent, Some(AttackKind::Strike), 2)),
            "{hits:?}"
        );
    }
    for template in [1, 3] {
        assert_eq!(
            arena.brain(template).await.state,
            "tracing",
            "template {template}"
        );
    }
    assert!(arena.vitals(2).await.hp < 100 && arena.vitals(4).await.hp < 100);
    // The ranged action: fighting its NPC target, but no cast shown and no strike.
    let caster = arena.npcs[&5];
    let brain = arena.brain(5).await;
    assert_eq!((brain.state, brain.target), ("fighting", Some(arena.npcs[&6])));
    assert!(actions.iter().all(|action| action.id != caster), "{actions:?}");
    assert!(hits.iter().all(|hit| hit.attacker != caster), "{hits:?}");
    assert_eq!(arena.vitals(6).await.hp, 100);
    arena.stop().await;
}
