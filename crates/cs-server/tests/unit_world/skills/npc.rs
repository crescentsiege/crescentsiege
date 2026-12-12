//! NPC and monster magic (specs/47 §5): casters, specials, healers, NPC mp and interruption,
//! the `npc_action` rule and seeded replays. Ports of the socket tests in
//! `tests/zone/skills_npc.rs` on the world arena of this target.

use std::fmt::Write as _;

use cs_bot::proto::{AttackKind, SkillCast, SkillCode, SkillInterruptedReason};

use super::super::release::Content;
use super::super::{Arena, Command, ServerMessage, Timed, player};

const SKILLS: &str = "
[[row]]
id = 101
name = 'test.ranged'
aim = 'target'
affects = 'enemies'
range = 9.0
required = 99
weapon_any = true
item = 9001
require_item = 9001
mp_cost = 7
hp_cost = 4
cast_time = 0.25
cast_slot = 'background'
cast_keep = 0
flight_speed = 40.0
cooldown = 4

[[row]]
id = 102
name = 'test.single'
aim = 'target'
affects = 'enemies'
range_mode = 'reach'
cast_time = 0.01

[[row]]
id = 103
name = 'test.area'
aim = 'target'
affects = 'enemies'
range = 0.1
cast_time = 0.2

[[row]]
id = 104
name = 'test.heal'
aim = 'friend_or_self'
affects = 'friends'
range = 5.0
";

const EFFECTS: &str = "
[[row]]
skill = 101
order = 0
kind = 'spell'
amount = -4
[[row]]
skill = 102
order = 0
kind = 'spell'
amount = -4
[[row]]
skill = 103
order = 0
kind = 'spell'
amount = -4
radius = 2
[[row]]
skill = 104
order = 0
kind = 'spell'
amount = 25
";

const RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function(caster)
        return {hp = if caster.kind == "player" then 35 else 2, mp = 0,
                attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    npc_heal = function() return 11 end,
    skill_timing = function(caster, skill)
        return {cast_time = if skill.id == 101 and caster.nation == 2 then 0.15 else skill.cast_time,
                cooldown = skill.cooldown}
    end,
    skill_check = function(caster, skill, target, point)
        if caster.kind == "player" or point ~= nil or caster.carried_counts["9001"] ~= nil then
            return {kind = "not_allowed"}
        end
        return {kind = "ok"}
    end,
    skill_damage = function(caster, target, skill, effect, grade, power, rng)
        assert(caster.nation == 2 and target.nation == 1 and power == nil)
        return {hp = rng:int(4, 9), mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
}
"#;

/// The NPC skill content: the behaviour profile of the NPC tests with `npc` as `profile/npc.toml`,
/// the skill, effect and item rows above, and `rules`.
fn fixture_with_skills(npc: &str, templates: &str, combat: &str, spawns: &str, rules: &str) -> Content {
    Content::new()
        .part("interest", "region_size = 16.0\nradius = 1\n")
        .part("npc", npc)
        .part("wander", "player_radius = 0.0\n")
        .part("leash", "")
        .part("regen", "interval = 600.0\n")
        .part("combat", "protect_own_nation = false\n")
        .part("skills", "range_target_radius = true\n")
        .rules(rules)
        .templates(templates)
        .combat(combat)
        .zone(spawns)
        .file("tables/skills.toml", SKILLS)
        .file("tables/skill_effects.toml", EFFECTS)
        .file("tables/items.toml", "[[row]]\nid = 9001\nname = 'test.reagent'\n")
}

fn placements(actors: &[(u32, f32, f32)]) -> (String, String) {
    let mut templates = String::new();
    let mut spawns = String::new();
    for (id, x, z) in actors {
        writeln!(templates, "[[row]]\nid = {id}\nnation = 2").unwrap();
        writeln!(
            spawns,
            "[[spawn]]\ntemplate = {id}\nposition = [{x:.1}, 0.0, {z:.1}]\nheading = 0.0"
        )
        .unwrap();
    }
    (templates, spawns)
}

async fn order(arena: &Arena, template: u32) {
    arena
        .apply(Command::OrderNpc {
            npc: arena.npcs[&template],
            target: arena.ids[0],
            leash: 30.0,
        })
        .await;
}

async fn seeded_npc_cast_trace() -> Vec<(u64, ServerMessage)> {
    let (templates, spawns) = placements(&[
        (1, 4.0, 10.0),
        (2, 11.0, 10.0),
        (3, 13.0, 10.0),
        (4, 12.0, 6.0),
        (5, 13.0, 6.0),
        (6, 16.0, 10.0),
        (7, 12.0, 9.0),
        (8, 11.0, 8.7),
    ]);
    let mut arena = Arena::start(
        fixture_with_skills(
            "cast_min = 0.1\ncast_action = 17\nheal_action = 18\n",
            &templates,
            "
[[row]]
id = 1
attack_style = 'ranged'
attack_range = 2.0
attack_interval = 2
cast_time = 1
cast_skill = 101
[[row]]
id = 2
attack_range = 2.0
attack_interval = 2
special_skill = 102
special_chance = 10000
special_delay = 0.25
[[row]]
id = 3
attack_range = 2.0
attack_interval = 2
special_skill = 103
special_chance = 10000
special_area = true
[[row]]
id = 4
flags = ['healer']
heal_skill = 104
attack_range = 2.0
attack_interval = 2
idle_time = 0.1
[[row]]
id = 5
aggression = 'peaceful'
[[row]]
id = 6
attack_style = 'ranged'
attack_range = 5.0
attack_interval = 2
cast_time = 0.2
[[row]]
id = 7
attack_interval = 2
attack_range = 2.0
[[row]]
id = 8
flags = ['healer']
attack_range = 1.5
cast_time = 0.15
attack_interval = 2
idle_time = 0.1
",
            &spawns,
            RULES,
        ),
        &[player("Target", 12.0, 10.0), player("Nearby", 13.0, 11.0)],
    )
    .await;

    for template in [1, 2, 3, 6, 7] {
        order(&arena, template).await;
    }
    for template in [5, 8] {
        arena.strike(0, template).await;
    }
    arena.messages(0).await;

    let mut trace = Vec::new();
    for tick in 1..=12 {
        arena.tick(1).await;
        if tick == 5 {
            arena.strike(0, 1).await;
        }
        for message in arena.messages(0).await {
            if matches!(
                message,
                ServerMessage::SkillCastStart(_)
                    | ServerMessage::SkillFire(_)
                    | ServerMessage::SkillEffect(_)
                    | ServerMessage::SkillInterrupted(_)
                    | ServerMessage::EntityAction(_)
                    | ServerMessage::AttackResult(_)
                    | ServerMessage::EntityMove(_)
                    | ServerMessage::EntityState(_)
            ) {
                trace.push((tick, message));
            }
        }
    }

    let target = arena.ids[0];
    let nearby = arena.ids[1];
    let ranged = arena.npcs[&1];
    let patient = arena.npcs[&5];
    for (skill, caster, aim, duration, elapsed, flight, targets) in [
        (101, ranged, Some(target), 0.15, 3, 4, vec![target]),
        (102, arena.npcs[&2], Some(target), 0.1, 2, 0, vec![target]),
        (103, arena.npcs[&3], None, 0.2, 4, 0, vec![target, nearby]),
        (104, arena.npcs[&4], Some(patient), 0.1, 2, 0, vec![patient]),
    ] {
        let (start_tick, start) = trace
            .iter()
            .find_map(|(tick, event)| match event {
                ServerMessage::SkillCastStart(start) if start.skill == skill => Some((*tick, start)),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            (
                start.caster,
                start.target,
                start.point,
                start.cast_time,
                start.seq
            ),
            (caster, aim, None, duration, None)
        );
        let (fire_tick, fire) = trace
            .iter()
            .find_map(|(tick, event)| match event {
                ServerMessage::SkillFire(fire) if fire.cast == start.cast => Some((*tick, fire)),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            (
                fire_tick,
                fire.caster,
                fire.target,
                fire.point,
                fire.item,
                fire.cooldown,
                fire.seq
            ),
            (start_tick + elapsed, caster, aim, None, None, None, None)
        );
        assert_eq!(fire.landing, flight as f32 / 20.0);
        let (land_tick, land) = trace
            .iter()
            .find_map(|(tick, event)| match event {
                ServerMessage::SkillEffect(land) if land.cast == start.cast => Some((*tick, land)),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            (land_tick, land.caster, land.point, land.blocked),
            (fire_tick + flight, Some(caster), None, false)
        );
        assert_eq!(
            land.entries.iter().map(|hit| hit.target).collect::<Vec<_>>(),
            targets
        );
        assert!(land.entries.iter().all(|hit| if skill == 104 {
            hit.hp == 25
        } else {
            (-9..=-4).contains(&hit.hp)
        }));
    }
    assert!(
        trace
            .iter()
            .all(|(_, event)| !matches!(event, ServerMessage::SkillInterrupted(_))
                && !matches!(event, ServerMessage::EntityMove(movement) if movement.id == ranged))
    );
    assert_eq!(arena.vitals(1).await.hp, 61);
    assert_eq!(arena.vitals(1).await.mp, 0);
    assert_eq!(arena.brain(1).await.delay, 40);
    let ranged_fire = trace
        .iter()
        .find_map(|(tick, event)| match event {
            ServerMessage::SkillFire(fire) if fire.caster == ranged => Some(*tick),
            _ => None,
        })
        .unwrap();
    assert_eq!(arena.brain(1).await.last_action, ranged_fire);
    // SKS-036: the ranged caster's hp cost, paid at fire, changes its hp percent, which is shown.
    assert!(
        trace.iter().any(|(tick, event)| *tick == ranged_fire
            && matches!(event, ServerMessage::EntityState(state) if state.id == ranged)),
        "{trace:?}"
    );
    assert_eq!(arena.brain(2).await.delay, 45);
    assert_eq!(arena.vitals(5).await.hp, 90);

    for (template, number, aim) in [(6, 17, target), (8, 18, arena.npcs[&8])] {
        assert!(
            trace
                .iter()
                .any(|(_, event)| matches!(event, ServerMessage::EntityAction(action)
            if action.id == arena.npcs[&template] && action.action == number && action.target == Some(aim)))
        );
    }
    for (template, kind) in [(6, AttackKind::Ranged), (7, AttackKind::Strike)] {
        assert!(trace.iter().any(|(_, event)| matches!(event, ServerMessage::AttackResult(hit)
            if hit.attacker == arena.npcs[&template] && hit.target == target && hit.kind == Some(kind) && hit.damage == 2)));
    }
    assert_eq!(arena.vitals(8).await.hp, 76);
    arena.stop().await;
    trace
}

/// SKS-081: a ranged NPC with a `cast_skill` casts it on its target (cast time the larger of
/// `skill_timing` and `npc.cast_min`; delay `attack_interval` after fire; it does not move while
/// casting). SKS-082: `special_skill` at `special_chance`, around itself with `special_area`, with
/// `special_delay`. SKS-083: a healer casts `heal_skill` on its patient. SKS-080: no known,
/// item, weapon or cost checks for the NPC; it is not interrupted by a hit. Templates naming no
/// skill keep WLD-072 to WLD-074. SKS-085: the same seed and inputs give the same messages.
#[tokio::test]
async fn sks_080_081_082_083_085_npc_casters_specials_and_healers_replay_from_the_seed() {
    let _timed = Timed::start("sks_085");
    assert_eq!(seeded_npc_cast_trace().await, seeded_npc_cast_trace().await);
}

/// SKS-080: a skill whose `forms` a player must be in is refused to a player in no form
/// (`form`), while an NPC casts it without the form check.
#[tokio::test]
async fn sks_080_npc_cast_ignores_the_player_form_requirement() {
    let _timed = Timed::start("sks_080_form");
    let (templates, spawns) = placements(&[(1, 4.0, 10.0)]);
    let skills = SKILLS.replace("required = 99", "forms = [1]");
    let fixture = fixture_with_skills(
        "",
        &templates,
        "[[row]]\nid = 1\nattack_style = 'ranged'\ncast_skill = 101",
        &spawns,
        RULES,
    )
    .file("tables/skills.toml", &skills)
    .file("tables/forms.toml", "[[row]]\nid = 1");
    let mut arena = Arena::start(fixture, &[player("Target", 12.0, 10.0)]).await;
    let npc = arena.npcs[&1];
    let bot = &arena.bots[0];
    let target = arena.ids[0];
    bot.skill_cast(SkillCast {
        seq: 1,
        skill: 101,
        target: Some(npc),
        point: None,
        power: None,
        status: None,
        familiar: None,
    })
    .unwrap();
    assert!(arena.messages(0).await.iter().any(|event| matches!(event,
        ServerMessage::SkillFailed(failed)
        if failed.skill == 101 && failed.seq == Some(1) && failed.code == SkillCode::Form)));

    order(&arena, 1).await;
    arena.tick(12).await;
    let events = arena.messages(0).await;
    let cast = events
        .iter()
        .find_map(|event| match event {
            ServerMessage::SkillFire(fire)
                if fire.caster == npc && fire.skill == 101 && fire.target == Some(target) =>
            {
                Some(fire.cast)
            }
            _ => None,
        })
        .expect("the NPC should fire its skill without a form");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ServerMessage::SkillEffect(effect)
        if effect.cast == cast && effect.entries.iter().any(|hit| hit.target == target && hit.hp < 0)))
    );
    arena.stop().await;
}

/// SKS-080: with `npc.skill_mp` an NPC pays its skill's mp at fire, and with
/// `npc.cast_interruptible` a hit interrupts its cast.
#[tokio::test]
async fn sks_080_npc_mp_and_hit_interruption_follow_the_npc_settings() {
    let _timed = Timed::start("sks_080_mp");
    let (templates, spawns) = placements(&[(1, 4.0, 10.0)]);
    let mut arena = Arena::start(
        fixture_with_skills(
            "skill_mp = true\ncast_interruptible = true\n",
            &templates,
            "
[[row]]
id = 1
attack_style = 'ranged'
attack_range = 2.0
attack_interval = 0.1
cast_skill = 101
hp_max = 200
mp_max = 20
",
            &spawns,
            RULES,
        ),
        &[player("Target", 12.0, 10.0)],
    )
    .await;
    order(&arena, 1).await;
    arena.tick(6).await;
    let start = arena
        .messages(0)
        .await
        .into_iter()
        .find_map(|event| match event {
            ServerMessage::SkillCastStart(start) => Some(start),
            _ => None,
        })
        .unwrap();
    arena.strike(0, 1).await;
    assert!(arena.messages(0).await.iter().any(|event| matches!(event,
        ServerMessage::SkillInterrupted(interruption)
        if interruption.cast == start.cast && interruption.reason == SkillInterruptedReason::Hit)));
    assert_eq!(arena.vitals(1).await.hp, 165);
    assert_eq!(arena.vitals(1).await.mp, 20);
    arena.tick(30).await;
    let events = arena.messages(0).await;
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, ServerMessage::SkillFire(_)))
            .count(),
        1
    );
    assert_eq!(arena.vitals(1).await.hp, 161);
    assert_eq!(arena.vitals(1).await.mp, 13);
    arena.tick(100).await;
    let events = arena.messages(0).await;
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, ServerMessage::SkillFire(_)))
            .count(),
        1
    );
    assert_eq!(arena.vitals(1).await.mp, 6);
    arena.tick(100).await;
    assert!(
        arena
            .messages(0)
            .await
            .iter()
            .all(|event| !matches!(event, ServerMessage::SkillCastStart(_)))
    );
    arena.stop().await;
}

/// SKS-054, WLD-084: the tick of an over-time instance that an NPC's cast left on another NPC
/// credits the target's damage list as a strike would: under `npc.count_npc_overkill` the
/// tick's whole hp change, and nothing for a tick that takes only mp.
#[tokio::test]
async fn sks_054_wld_084_an_npc_over_time_tick_credits_its_hp_change() {
    let _timed = Timed::start("sks_054_overkill");
    let mut credited = Vec::new();
    for stat in ["hp", "mp"] {
        let (templates, spawns) = placements(&[(1, 10.0, 10.0), (2, 14.0, 10.0)]);
        let effects = format!(
            "[[row]]\nskill = 102\norder = 0\nkind = 'over_time'\nstatus = 1\nstat = '{stat}'\ntotal = -40\nduration = 1\ninterval = 2\n"
        );
        let arena = Arena::start(
            fixture_with_skills(
                "cast_min = 0.1\ncount_npc_overkill = true\n",
                &templates,
                "
[[row]]
id = 1
attack_style = 'ranged'
cast_skill = 102
mp_max = 20
[[row]]
id = 2
aggression = 'peaceful'
hp_max = 10
mp_max = 20
",
                &spawns,
                RULES,
            )
            .file("tables/skill_effects.toml", &effects)
            .file("tables/statuses.toml", "[[row]]\nid = 1\nkey = 'periodic'\n"),
            &[player("Witness", 12.0, 13.0)],
        )
        .await;
        let (npc, target) = (arena.npcs[&1], arena.npcs[&2]);
        arena.apply(Command::SetNpcNation(target, 1)).await;
        arena
            .apply(Command::OrderNpc {
                npc,
                target,
                leash: 30.0,
            })
            .await;
        // The cast lands at once; its one tick comes two seconds later.
        arena.tick(80).await;
        let vitals = arena.vitals(2).await;
        credited.push((stat, vitals.hp, vitals.mp, vitals.total));
        arena.stop().await;
    }
    assert_eq!(credited, [("hp", 0, 20, 40), ("mp", 10, 0, 0)]);
}

/// SKS-082: the `npc_action` rule's `skill` is cast (around the NPC with `area`) and its extra
/// delay is added; an invalid delay falls back to the template's `special_skill` and delay.
#[tokio::test]
async fn sks_082_npc_action_rule_picks_the_skill_area_and_delay() {
    let _timed = Timed::start("sks_082");
    for (delay, expected, expected_delay) in [(0.25, 103, 45), (-1.0, 102, 40)] {
        let (templates, spawns) = placements(&[(1, 13.0, 10.0)]);
        let rules = RULES.replacen(
            "return {",
            r#"
return {
    npc_action = function(npc, target, rng)
        assert(npc.template.special_skill == 102 and target.kind == "player" and rng:int(1, 1) == 1)
        return {kind = "skill", skill = 103, area = true, extra_delay = fixture_delay}
    end,
"#,
            1,
        );
        let rules = rules.replace("fixture_delay", &delay.to_string());
        let mut arena = Arena::start(
            fixture_with_skills(
                "",
                &templates,
                "
[[row]]
id = 1
attack_range = 2.0
attack_interval = 2.0
special_skill = 102
special_chance = 10000
",
                &spawns,
                &rules,
            ),
            &[player("Target", 12.0, 10.0)],
        )
        .await;
        order(&arena, 1).await;
        arena.tick(12).await;
        let events = arena.messages(0).await;
        assert!(
        events
            .iter()
            .any(|event| matches!(event, ServerMessage::SkillCastStart(start)
        if start.skill == expected && start.target == (expected == 102).then_some(arena.ids[0]) && start.point.is_none()))
    );
        assert!(events.iter().any(|event| matches!(event, ServerMessage::SkillEffect(effect)
        if effect.skill == expected && effect.entries.len() == 1 && effect.entries.first().is_some_and(|hit| hit.target == arena.ids[0]))));
        assert_eq!(arena.brain(1).await.delay, expected_delay);
        arena.stop().await;
    }
}
