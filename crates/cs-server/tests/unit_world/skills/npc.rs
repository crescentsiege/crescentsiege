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

/// FMS-110 (SKS-080): a guard is summoned for a character only, so an NPC caster's skill whose
/// effect is `summon` is refused at its check: the NPC fires nothing and no guard spawns.
#[tokio::test]
async fn fms_110_an_npc_caster_cannot_summon_a_guard() {
    let _timed = Timed::start("fms_110_npc");
    let (mut templates, spawns) = placements(&[(1, 4.0, 10.0)]);
    templates.push_str("[[row]]\nid = 9\nnation = 2\n");
    let skills = format!(
        "{SKILLS}\n[[row]]\nid = 105\nname = 'test.call_guard'\naim = 'target'\naffects = 'enemies'\nrange = 9.0\ncast_time = 0.05\n"
    );
    let effects = format!(
        "{EFFECTS}\n[[row]]\nskill = 105\norder = 0\nkind = 'summon'\ncompanion = 1\nduration = -1\n"
    );
    let fixture = fixture_with_skills(
        "",
        &templates,
        "[[row]]\nid = 1\nattack_style = 'ranged'\ncast_skill = 105\n[[row]]\nid = 9",
        &spawns,
        RULES,
    )
    .file("tables/skills.toml", &skills)
    .file("tables/skill_effects.toml", &effects)
    .file(
        "tables/companion_kinds.toml",
        "[[row]]\nid = 1\nkey = 'test_guard'\nrole = 'guard'\ntemplate = 9\n",
    );
    let mut arena = Arena::start(fixture, &[player("Target", 12.0, 10.0)]).await;
    let npc = arena.npcs[&1];
    order(&arena, 1).await;
    arena.tick(12).await;
    let events = arena.messages(0).await;
    assert!(
        !events.iter().any(|event| matches!(event,
            ServerMessage::SkillFire(fire) if fire.caster == npc && fire.skill == 105)),
        "the NPC fired its guard summon: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ServerMessage::CompanionInfo(_))),
        "{events:?}"
    );
    arena.stop().await;
}

/// SKS-032 (WLD-083): an NPC's relation to a player is `enemy` only when the player could strike
/// it. With `combat.protect_own_nation`, an `enemies` area the NPC casts around itself hits its
/// target of another nation and spares a player of its own nation standing beside it.
#[tokio::test]
async fn sks_032_an_npc_area_spares_a_player_of_its_own_nation() {
    let _timed = Timed::start("sks_032_npc_area");
    let (templates, spawns) = placements(&[(1, 13.0, 10.0)]);
    let rules = RULES.replacen(
        "return {",
        r#"
return {
    npc_action = function(npc, target, rng)
        return {kind = "skill", skill = 103, area = true, extra_delay = 0}
    end,
"#,
        1,
    );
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
        )
        .part("combat", "protect_own_nation = true\n"),
        &[player("Target", 12.0, 10.0), player("Ally", 13.5, 10.5).nation(2)],
    )
    .await;
    order(&arena, 1).await;
    arena.tick(12).await;
    let events = arena.messages(0).await;
    let hit: Vec<_> = events
        .iter()
        .find_map(|event| match event {
            ServerMessage::SkillEffect(effect) if effect.skill == 103 => {
                Some(effect.entries.iter().map(|entry| entry.target).collect())
            }
            _ => None,
        })
        .expect("the NPC's area landed");
    assert_eq!(hit, [arena.ids[0]]);
    arena.stop().await;
}

/// SKS-034, SKS-084: a status on an NPC with a `cast_speed` mod of 200 percent divides its cast
/// times by 2, as for a player: a 1 s skill starts with a 0.5 s cast time.
#[tokio::test]
async fn sks_034_sks_084_an_npc_casts_faster_under_a_cast_speed_status() {
    let _timed = Timed::start("sks_084_cast_speed");
    let (templates, spawns) = placements(&[(1, 13.0, 10.0)]);
    let skills = format!(
        "{SKILLS}
[[row]]
id = 106
name = 'test.quicken'
aim = 'target'
affects = 'npcs'
range_mode = 'unlimited'

[[row]]
id = 107
name = 'test.slow_bolt'
aim = 'target'
affects = 'enemies'
range = 9.0
cast_time = 1.0
"
    );
    let effects = format!(
        "{EFFECTS}
[[row]]
skill = 106
order = 0
kind = 'status'
status = 1
duration = 30
mods = [{{value = 'cast_speed', add = 0, percent = 200}}]

[[row]]
skill = 107
order = 0
kind = 'spell'
amount = -1
"
    );
    // The fixture's timing rule and its refusal of player casts are left out.
    let rules = RULES
        .replace(
            "    skill_timing = function(caster, skill)
        return {cast_time = if skill.id == 101 and caster.nation == 2 then 0.15 else skill.cast_time,
                cooldown = skill.cooldown}
    end,
",
            "",
        )
        .replace("caster.kind == \"player\" or ", "");
    assert!(!rules.contains("skill_timing") && rules.contains("skill_check"));
    let fixture = fixture_with_skills(
        "",
        &templates,
        "[[row]]\nid = 1\nattack_style = 'ranged'\ncast_skill = 107",
        &spawns,
        &rules,
    )
    .file("tables/skills.toml", &skills)
    .file("tables/skill_effects.toml", &effects)
    .file("tables/statuses.toml", "[[row]]\nid = 1\nkey = 'quickened'\n");
    let mut arena = Arena::start(fixture, &[player("Target", 12.0, 10.0)]).await;
    let npc = arena.npcs[&1];
    arena.bots[0]
        .skill_cast(SkillCast {
            seq: 1,
            skill: 106,
            target: Some(npc),
            point: None,
            power: None,
            status: None,
            familiar: None,
        })
        .unwrap();
    arena.tick(1).await;
    let events = arena.messages(0).await;
    assert!(
        events.iter().any(|event| matches!(event,
            ServerMessage::SkillEffect(effect) if effect.skill == 106 && effect.entries.iter().any(|hit| hit.target == npc))),
        "{events:?}"
    );
    order(&arena, 1).await;
    arena.tick(40).await;
    let events = arena.messages(0).await;
    let start = events
        .iter()
        .find_map(|event| match event {
            ServerMessage::SkillCastStart(start) if start.caster == npc && start.skill == 107 => Some(start),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the NPC started no cast: {events:?}"));
    assert_eq!(start.cast_time, 0.5);
    arena.stop().await;
}

/// SKS-034 (Q-2534): an NPC's cast fires on the first tick boundary at or after its due moment,
/// never between ticks: the zone's fire between ticks, run 49 ms into each tick while the NPC's
/// 1 s cast runs, fires nothing, and the cast fires in the tick 20 boundaries after it started.
#[tokio::test]
async fn sks_034_q_2534_an_npc_cast_fires_on_the_boundary_not_between_ticks() {
    let _timed = Timed::start("sks_034_q_2534_npc");
    let (templates, spawns) = placements(&[(1, 9.0, 10.0)]);
    let skills = format!(
        "{SKILLS}\n[[row]]\nid = 110\nname = 'test.slow_npc_bolt'\naim = 'target'\naffects = 'enemies'\nrange = 9.0\ncast_time = 1.0\n"
    );
    let effects = format!("{EFFECTS}\n[[row]]\nskill = 110\norder = 0\nkind = 'spell'\namount = -1\n");
    let fixture = fixture_with_skills(
        "",
        &templates,
        "[[row]]\nid = 1\nattack_style = 'ranged'\ncast_skill = 110",
        &spawns,
        RULES,
    )
    .file("tables/skills.toml", &skills)
    .file("tables/skill_effects.toml", &effects);
    let mut arena = Arena::start(fixture, &[player("Target", 12.0, 10.0)]).await;
    let npc = arena.npcs[&1];
    order(&arena, 1).await;
    let fired = |events: &[ServerMessage]| {
        events
            .iter()
            .any(|event| matches!(event, ServerMessage::SkillFire(fire) if fire.caster == npc && fire.skill == 110))
    };
    let mut started = None;
    for _ in 0..200 {
        arena.tick(1).await;
        let events = arena.messages(0).await;
        assert!(
            !fired(&events),
            "the NPC fired before its cast started: {events:?}"
        );
        if let Some(start) = events.iter().find_map(|event| match event {
            ServerMessage::SkillCastStart(start) if start.caster == npc && start.skill == 110 => {
                Some(start.cast)
            }
            _ => None,
        }) {
            started = Some(start);
            break;
        }
    }
    started.expect("the NPC started no cast");
    for tick in 1..=20 {
        arena
            .apply(Command::FireDue(std::time::Duration::from_millis(49)))
            .await;
        let between = arena.messages(0).await;
        assert!(!fired(&between), "the NPC fired between ticks: {between:?}");
        arena.tick(1).await;
        let events = arena.messages(0).await;
        assert_eq!(fired(&events), tick == 20, "tick {tick}: {events:?}");
    }
    arena.stop().await;
}

/// SKS-081 (WLD-060): an NPC that acts by casting tests its cast's range for its reach: with its
/// target 8 m away and a 3 m skill it closes in first, and fires once within range.
#[tokio::test]
async fn sks_081_an_npc_caster_closes_to_its_skill_range_before_casting() {
    let _timed = Timed::start("sks_081_reach");
    let (templates, spawns) = placements(&[(1, 4.0, 10.0)]);
    let skills = format!(
        "{SKILLS}\n[[row]]\nid = 108\nname = 'test.close_bolt'\naim = 'target'\naffects = 'enemies'\nrange = 3.0\ncast_time = 0.1\n"
    );
    let effects = format!("{EFFECTS}\n[[row]]\nskill = 108\norder = 0\nkind = 'spell'\namount = -1\n");
    let fixture = fixture_with_skills(
        "",
        &templates,
        "[[row]]\nid = 1\nattack_style = 'ranged'\ncast_skill = 108",
        &spawns,
        RULES,
    )
    .file("tables/skills.toml", &skills)
    .file("tables/skill_effects.toml", &effects);
    let mut arena = Arena::start(fixture, &[player("Target", 12.0, 10.0)]).await;
    let (npc, target) = (arena.npcs[&1], arena.ids[0]);
    order(&arena, 1).await;
    let mut fired = None;
    for _ in 0..200 {
        arena.tick(1).await;
        if arena.messages(0).await.iter().any(|event| matches!(event,
            ServerMessage::SkillFire(fire) if fire.caster == npc && fire.skill == 108 && fire.target == Some(target)))
        {
            fired = Some(arena.spawned(1).await.1);
            break;
        }
    }
    let at = fired.expect("the NPC never fired its skill");
    let distance = (at[0] - 12.0).hypot(at[2] - 10.0);
    assert!(distance < 7.0, "the NPC fired from {distance} m away");
    arena.stop().await;
}

/// SKS-080 (SKS-031 step 10): an NPC's ground-aimed skill is aimed at its target's position: the
/// caster fires at the point where its target stands.
#[tokio::test]
async fn sks_080_an_npc_ground_skill_is_aimed_at_its_targets_position() {
    let _timed = Timed::start("sks_080_ground");
    let (templates, spawns) = placements(&[(1, 4.0, 10.0)]);
    let skills = format!(
        "{SKILLS}\n[[row]]\nid = 109\nname = 'test.ground_burst'\naim = 'ground'\naffects = 'enemies'\nrange = 9.0\ncast_time = 0.1\n"
    );
    let effects =
        format!("{EFFECTS}\n[[row]]\nskill = 109\norder = 0\nkind = 'spell'\namount = -1\nradius = 1\n");
    // The fixture's rule refuses aimed casts; this one lets them through.
    let rules = RULES.replace(" or point ~= nil", "");
    let fixture = fixture_with_skills(
        "",
        &templates,
        "[[row]]\nid = 1\nattack_style = 'ranged'\ncast_skill = 109",
        &spawns,
        &rules,
    )
    .file("tables/skills.toml", &skills)
    .file("tables/skill_effects.toml", &effects);
    let mut arena = Arena::start(fixture, &[player("Target", 12.0, 10.0)]).await;
    let npc = arena.npcs[&1];
    order(&arena, 1).await;
    arena.tick(40).await;
    let events = arena.messages(0).await;
    let point = events
        .iter()
        .find_map(|event| match event {
            ServerMessage::SkillFire(fire) if fire.caster == npc && fire.skill == 109 => Some(fire.point),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the NPC fired no ground skill: {events:?}"));
    assert_eq!(point, Some([12.0, 0.0, 10.0]));
    arena.stop().await;
}

/// The departed-caster content (Q-2162): skill 110 flies at 1 m/s and heals, on landing, the
/// caster's friends within 3 m of its target (an effect `affects` of `friends`). Template 1 (nation
/// 2) casts it, or stands peaceful when `npc_casts` is false; templates 2 (nation 2), 3 (nation 1)
/// and 4 (nation 1, not attackable) stand by, peaceful. `combat.protect_own_nation` as given.
fn departed_fixture(protect_own_nation: bool, npc_casts: bool) -> Content {
    let skills = format!(
        "{SKILLS}\n[[row]]\nid = 110\nname = 'test.slow_balm'\naim = 'target'\naffects = 'enemies'\nrange = 20.0\nflight_speed = 1.0\n"
    );
    let effects = format!(
        "{EFFECTS}\n[[row]]\nskill = 110\norder = 0\nkind = 'spell'\namount = 5\nradius = 3\naffects = 'friends'\n"
    );
    let templates = "[[row]]\nid = 1\nnation = 2\n[[row]]\nid = 2\nnation = 2\n\
         [[row]]\nid = 3\nnation = 1\n[[row]]\nid = 4\nnation = 1\nattackable = false\n";
    let mut spawns = String::new();
    for (template, x, z) in [(1, 4.0, 10.0), (2, 11.0, 11.0), (3, 13.0, 9.0), (4, 11.5, 9.0)] {
        writeln!(
            spawns,
            "[[spawn]]\ntemplate = {template}\nposition = [{x:.1}, 0.0, {z:.1}]\nheading = 0.0\nmove = 'stand'"
        )
        .unwrap();
    }
    // The fixture's rule refuses players' casts; here they may cast.
    let rules = RULES.replace("caster.kind == \"player\" or ", "");
    fixture_with_skills(
        "",
        templates,
        &format!(
            "[[row]]\nid = 1\n{}\n[[row]]\nid = 2\naggression = 'peaceful'\n\
             [[row]]\nid = 3\naggression = 'peaceful'\n[[row]]\nid = 4\naggression = 'peaceful'\n",
            if npc_casts {
                "attack_style = 'ranged'\ncast_skill = 110"
            } else {
                "aggression = 'peaceful'"
            }
        ),
        &spawns,
        &rules,
    )
    .part("combat", &format!("protect_own_nation = {protect_own_nation}\n"))
    .file("tables/skills.toml", &skills)
    .file("tables/skill_effects.toml", &effects)
}

/// Ticks until skill 110's landing reaches player `seen_by`, and the entities it healed.
async fn departed_landing(arena: &mut Arena, seen_by: usize) -> Vec<u32> {
    for _ in 0..400 {
        arena.tick(1).await;
        for message in arena.messages(seen_by).await {
            if let ServerMessage::SkillEffect(effect) = message
                && effect.skill == 110
            {
                let mut healed: Vec<_> = effect.entries.iter().map(|entry| entry.target).collect();
                healed.sort_unstable();
                return healed;
            }
        }
    }
    panic!("skill 110 never landed");
}

/// SKS-032, SKS-038 (Q-2162): a landing whose NPC caster has despawned judges `affects` by the
/// caster's relation as last seen. Its friends: an NPC of its nation 2 and, with
/// `combat.protect_own_nation` (else it is opposed to every player), a player of nation 2; not
/// its target (a nation-1 player), a nation-1 NPC, nor a nation-1 NPC that cannot be attacked.
#[tokio::test]
async fn sks_032_q_2162_a_departed_npc_casters_landing_keeps_its_relations() {
    let _timed = Timed::start("sks_032_q_2162_npc");
    for protect in [true, false] {
        let mut arena = Arena::start(
            departed_fixture(protect, true),
            &[player("Target", 12.0, 10.0), player("Kin", 12.5, 11.0).nation(2)],
        )
        .await;
        let caster = arena.npcs[&1];
        order(&arena, 1).await;
        let mut fired = false;
        for _ in 0..100 {
            arena.tick(1).await;
            if arena.messages(0).await.iter().any(|event| {
                matches!(event,
                ServerMessage::SkillFire(fire) if fire.caster == caster && fire.skill == 110)
            }) {
                fired = true;
                break;
            }
        }
        assert!(fired, "the NPC never cast skill 110");
        arena.apply(Command::DespawnNpc(caster)).await;
        let healed = departed_landing(&mut arena, 0).await;
        let mut expected = vec![arena.npcs[&2]];
        if protect {
            expected.push(arena.ids[1]);
        }
        expected.sort_unstable();
        assert_eq!(healed, expected, "protect_own_nation: {protect}");
        arena.stop().await;
    }
}

/// SKS-032, SKS-038 (Q-2162): a landing whose player caster has left judges `affects` by the
/// caster's relation as last seen. The nation-1 caster's friends: a nation-1 player, a nation-1
/// NPC (own-nation protection) and a nation-2 NPC that cannot be attacked; not a nation-2 player
/// nor its target, a nation-2 NPC.
#[tokio::test]
async fn sks_032_q_2162_a_departed_player_casters_landing_keeps_its_relations() {
    let _timed = Timed::start("sks_032_q_2162_player");
    // The player's target is the nation-2 NPC 2 at (11, 11), with nation-1 NPC 3 at (13, 9) and
    // the non-attackable NPC 4 (made nation 2) at (11.5, 9) around it.
    let mut arena = Arena::start(
        departed_fixture(true, false),
        &[
            player("Fellow", 12.0, 12.0),
            player("Foe", 10.0, 11.5).nation(2),
            player("Shooter", 4.0, 13.0),
        ],
    )
    .await;
    let (target, own_nation, unattackable) = (arena.npcs[&2], arena.npcs[&3], arena.npcs[&4]);
    arena.apply(Command::SetNpcNation(unattackable, 2)).await;
    arena.bots[2]
        .skill_cast(SkillCast {
            seq: 1,
            skill: 110,
            target: Some(target),
            point: None,
            power: None,
            status: None,
            familiar: None,
        })
        .unwrap();
    // The shooter's own marker: its session reads the cast only once its entry has finished,
    // which still waits on the storage thread after the zone has sent the snapshot that `enter`
    // returns on. Player 0's marker below orders only player 0's messages, not another session's.
    arena.messages(2).await;
    let shooter = arena.ids[2];
    let mut fired = false;
    for _ in 0..20 {
        arena.tick(1).await;
        if arena.messages(0).await.iter().any(|event| {
            matches!(event,
            ServerMessage::SkillFire(fire) if fire.caster == shooter && fire.skill == 110)
        }) {
            fired = true;
            break;
        }
    }
    assert!(fired, "the player never cast skill 110");
    // The caster leaves before its landing (8 s away). The dropped connection's departure saves
    // the character on the storage thread before the zone removes it, which no tick waits for:
    // a bounded count of ticks and markers, all on this runtime, can run out while that thread
    // has not been scheduled. Wait for the despawn itself instead; removal needs no tick, so the
    // flight does not move meanwhile.
    drop(arena.bots.pop());
    arena
        .wait(0, |event| {
            matches!(event, ServerMessage::EntityDespawn(despawn) if despawn.id == shooter).then_some(())
        })
        .await;
    let healed = departed_landing(&mut arena, 0).await;
    let mut expected = vec![arena.ids[0], own_nation, unattackable];
    expected.sort_unstable();
    assert_eq!(healed, expected);
    arena.stop().await;
}

/// A target skill with a range for an NPC caster's `cast_skill` (SKS-081), beside [`SKILLS`].
const BOLT: &str = "
[[row]]
id = 111
name = 'test.bolt'
aim = 'target'
affects = 'enemies'
range = 9.0
";

const BOLT_EFFECT: &str = "
[[row]]
skill = 111
order = 0
kind = 'spell'
amount = -4
";

/// The NPC cast content of the healer and faint tests: every NPC cast lasts 0.5 s
/// (`npc.cast_min`), templates 1 (a ranged caster of skill 111), 2 (a special of skill 102), 4 (a
/// healer of skill 104) and 5 (a peaceful NPC that does not move), all of nation 2.
fn half_second_casts(spawns: &str) -> Content {
    fixture_with_skills(
        "cast_min = 0.5\n",
        "
[[row]]
id = 1
nation = 2
[[row]]
id = 2
nation = 2
[[row]]
id = 4
nation = 2
[[row]]
id = 5
nation = 2
run_speed = 0.0
",
        "
[[row]]
id = 1
attack_style = 'ranged'
attack_range = 2.0
attack_interval = 2
cast_skill = 111
[[row]]
id = 2
attack_range = 2.0
attack_interval = 2
special_skill = 102
special_chance = 10000
[[row]]
id = 4
aggression = 'peaceful'
flags = ['healer']
heal_skill = 104
attack_range = 2.0
attack_interval = 2
idle_time = 0.1
[[row]]
id = 5
aggression = 'peaceful'
idle_time = 600.0
",
        spawns,
        RULES,
    )
    .file("tables/skills.toml", &format!("{SKILLS}{BOLT}"))
    .file("tables/skill_effects.toml", &format!("{EFFECTS}{BOLT_EFFECT}"))
}

/// Ticks one at a time, at most `limit` ticks, until player 0 sees `found` in a tick's messages.
async fn tick_until(arena: &mut Arena, limit: u32, found: impl Fn(&ServerMessage) -> bool) -> bool {
    for _ in 0..limit {
        arena.tick(1).await;
        if arena.messages(0).await.iter().any(&found) {
            return true;
        }
    }
    false
}

/// SKS-083 with WLD-074: a healer casting its `heal_skill` on a hurt ally is `healing` from the
/// cast's start, and after the fire returns to the state it healed from (`standing`) with delay
/// `attack_interval` (2 s, 40 ticks).
#[tokio::test]
async fn sks_083_wld_074_a_heal_skill_healer_is_healing_through_its_cast_then_resumes() {
    let _timed = Timed::start("sks_083_heal_states");
    let (_, spawns) = placements(&[(4, 12.0, 6.0), (5, 13.0, 6.0)]);
    let mut arena = Arena::start(half_second_casts(&spawns), &[player("Striker", 12.0, 10.0)]).await;
    let healer = arena.npcs[&4];
    arena.strike(0, 5).await;
    arena.messages(0).await;
    let started = tick_until(&mut arena, 60, |message| {
        matches!(message, ServerMessage::SkillCastStart(start) if start.caster == healer && start.skill == 104)
    })
    .await;
    assert!(started);
    assert_eq!(arena.brain_of(healer).await.state, "healing");
    let fired = tick_until(
        &mut arena,
        20,
        |message| matches!(message, ServerMessage::SkillFire(fire) if fire.caster == healer),
    )
    .await;
    assert!(fired);
    let brain = arena.brain_of(healer).await;
    assert_eq!((brain.state, brain.delay), ("standing", 40));
    arena.stop().await;
}

/// WLD-075 with SKS-081 to SKS-083: a faint cancels an NPC's skill cast and leaves it `fainting`,
/// whatever the cast was: a caster's ranged `cast_skill`, a special's skill or a heal. The end of
/// the cancelled cast does not set the state its fire would have set.
#[tokio::test]
async fn wld_075_a_faint_during_an_npc_skill_cast_leaves_it_fainting() {
    let _timed = Timed::start("wld_075_faint_cast");
    let (_, spawns) = placements(&[(1, 4.0, 10.0), (2, 11.0, 10.0), (4, 12.0, 6.0), (5, 13.0, 6.0)]);
    let mut arena = Arena::start(half_second_casts(&spawns), &[player("Target", 12.0, 10.0)]).await;
    for template in [1, 2] {
        order(&arena, template).await;
    }
    arena.strike(0, 5).await;
    arena.messages(0).await;
    let casts = [
        (arena.npcs[&1], 111),
        (arena.npcs[&2], 102),
        (arena.npcs[&4], 104),
    ];
    let mut fainted = Vec::new();
    for _ in 0..60 {
        arena.tick(1).await;
        for message in arena.messages(0).await {
            let ServerMessage::SkillCastStart(start) = message else {
                continue;
            };
            if casts.contains(&(start.caster, start.skill)) && !fainted.contains(&start.skill) {
                arena.apply(Command::FaintNpc(start.caster)).await;
                assert_eq!(
                    (start.skill, arena.brain_of(start.caster).await.state),
                    (start.skill, "fainting")
                );
                fainted.push(start.skill);
            }
        }
        if fainted.len() == casts.len() {
            break;
        }
    }
    fainted.sort_unstable();
    assert_eq!(fainted, [102, 104, 111]);
    arena.stop().await;
}
