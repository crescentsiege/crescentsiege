use cs_bot::proto::{EntityId, ServerMessage, SkillFire};
use cs_server::data::{AttackStyle, NpcFlag, NpcKind};

use super::{
    A, Command, Session, check_skill_zone,
    oracle::{distance, pop, seconds},
};

pub(super) async fn exercise(s: &mut Session<'_>) {
    if let Some(monster) = s.monster.take() {
        s.despawn(monster).await;
    }
    let (ranged, ranged_skill) = s.scenario.ranged;
    let (special, special_skill) = s.scenario.special;
    let content = s.server.content();
    assert_eq!(
        content.server_data.npc(s.scenario.monster).unwrap().template.kind,
        NpcKind::Monster
    );
    let ranged_combat = content.server_data.npc(ranged).unwrap().combat;
    let special_combat = content.server_data.npc(special).unwrap().combat;
    assert_eq!(ranged_combat.attack_style, AttackStyle::Ranged);
    let ranged_skill = checked_skill(s, ranged, "cast_skill", ranged_skill, ranged_combat.cast_skill);
    let special_skill = checked_skill(
        s,
        special,
        "special_skill",
        special_skill,
        special_combat.special_skill,
    );
    let chance = f64::from(special_combat.special_chance) / 10_000.0;
    assert!(
        chance > 0.0,
        "the special template needs a positive special_chance"
    );
    // The probability of no special in this many eligible strikes is <= 0.001.
    let strikes = ((0.001_f64.ln() / (-chance).ln_1p()).ceil() as u32).max(1);
    if let Some(published) = s.scenario.special_strikes {
        assert_eq!(strikes, published, "fixture special strike budget");
    }
    let [x, y, z] = s.actor(s.a.id).await.pos();
    let ranged_id = s.spawn(ranged, [x + 7.0, y, z]).await;
    s.applied(Command::OrderNpc {
        npc: ranged_id,
        target: s.a.id,
        leash: 24.0,
    })
    .await;
    observe(s, ranged_id, ranged_skill, s.a.id, None).await;
    s.despawn(ranged_id).await;

    s.gm(&format!("heal {A}")).await;
    let special_id = s.spawn(special, [x + 1.25, y, z]).await;
    s.applied(Command::OrderNpc {
        npc: special_id,
        target: s.a.id,
        leash: 24.0,
    })
    .await;
    observe(s, special_id, special_skill, s.a.id, Some(strikes)).await;

    let Some(healer) = s.scenario.healer else {
        eprintln!(
            "T-SKS-16: healer case skipped: the profile has no template with the healer flag (CS_M9_EXIT_HEALER unset)"
        );
        s.despawn(special_id).await;
        return;
    };
    let healer_combat = s.server.content().server_data.npc(healer).unwrap().combat;
    assert!(healer_combat.flags.contains(NpcFlag::Healer));
    let heal_skill = checked_skill(
        s,
        healer,
        "heal_skill",
        s.scenario.healer_skill,
        healer_combat.heal_skill,
    );

    let threshold = s.content().profile.float("npc.heal_threshold").unwrap_or(0.9);
    let [x, y, z] = s.actor(special_id).await.pos();
    let healer_id = s.spawn(healer, [x + 2.0, y, z]).await;
    assert!(
        distance(s.actor(healer_id).await.pos(), s.actor(special_id).await.pos())
            < f64::from(healer_combat.attack_range)
    );
    s.monster = Some(special_id);
    // WLD-074 starts the heal check when the idle delay ends. Wound the
    // patient just before that check so WLD-078 regeneration has less time to act.
    s.advance(
        seconds(f64::from(healer_combat.idle_time)).saturating_sub(1),
        true,
    )
    .await;
    s.watch().await;
    let mut patient = s.actor(special_id).await;
    for _ in 0..400 {
        s.applied(Command::Strike {
            attacker: s.a.id,
            target: special_id,
        })
        .await;
        s.oracle.strike(&mut s.inputs().await);
        patient = s.actor(special_id).await;
        assert!(patient.hp > 0, "use a sturdier special template or less damage");
        if f64::from(patient.hp) <= threshold * f64::from(patient.maximum("hp_max")) {
            break;
        }
    }
    assert!(
        f64::from(patient.hp) <= threshold * f64::from(patient.maximum("hp_max")),
        "A did not wound the special template for the healer"
    );
    s.batch().await;
    observe(s, healer_id, heal_skill, special_id, None).await;
    assert!(
        s.actor(special_id).await.hp > patient.hp,
        "heal_skill did not restore the special template's HP"
    );
    s.monster = None;
}

fn checked_skill(
    s: &Session<'_>,
    template: u32,
    field: &str,
    expected: Option<u32>,
    actual: Option<u32>,
) -> u32 {
    let source = format!("npc_combat row {template} field {field}");
    let actual = actual.unwrap_or_else(|| panic!("missing {source}"));
    if let Some(expected) = expected {
        assert_eq!(actual, expected, "{source}");
    }
    check_skill_zone(s.content(), s.scenario.zone, actual, &source);
    actual
}

async fn observe(s: &mut Session<'_>, caster: EntityId, skill: u32, target: EntityId, budget: Option<u32>) {
    s.watch().await;
    let mut tries = 0;
    let mut started = None;
    let mut fired: Option<(u64, SkillFire)> = None;
    for _ in 0..4_000 {
        let mut before = s.snapshot().await;
        let cursor = s.a.trace.len();
        s.advance(1, true).await;
        let mut calls = s.inputs().await;
        let actions = s.oracle.npc_action(&mut calls);
        if budget.is_some() {
            tries += u32::try_from(actions.len()).unwrap();
        }

        let mut result = None;
        let mut new_fire = false;
        for (_, message) in &s.a.trace[cursor..] {
            match message {
                ServerMessage::SkillCastStart(start) if start.caster == caster => {
                    assert_eq!((start.skill, start.seq), (skill, None));
                    let (duration, _) = s.oracle.timing(
                        s.content(),
                        &s.skill(skill),
                        &before[&caster],
                        pop(&mut calls, "skill_timing"),
                    );
                    assert!(duration > 0.0);
                    assert_eq!(start.cast_time, duration as f32);
                    assert!(
                        started
                            .replace((start.cast, s.tick + seconds(duration)))
                            .is_none()
                    );
                }
                ServerMessage::SkillFire(fire) if fire.caster == caster => {
                    assert_eq!((fire.skill, fire.seq), (skill, None));
                    assert_eq!(
                        fire.target,
                        Some(target),
                        "NPC {caster} used skill {skill} on the wrong target"
                    );
                    if let Some((cast, deadline)) = started {
                        assert_eq!((fire.cast, s.tick), (cast, deadline), "NPC fire deadline");
                    } else {
                        let (duration, _) = s.oracle.timing(
                            s.content(),
                            &s.skill(skill),
                            &before[&caster],
                            pop(&mut calls, "skill_timing"),
                        );
                        assert_eq!(duration, 0.0, "NPC fired without SkillCastStart");
                    }
                    assert!(
                        fired.replace((s.tick, fire.clone())).is_none(),
                        "NPC fired again before landing"
                    );
                    new_fire = true;
                }
                ServerMessage::SkillEffect(effect)
                    if fired.as_ref().is_some_and(|(_, fire)| effect.cast == fire.cast) =>
                {
                    assert!(
                        result.replace(effect.clone()).is_none(),
                        "unexpected simultaneous NPC effects"
                    );
                }
                _ => (),
            }
        }
        if let Some(limit) = budget {
            assert!(tries <= limit, "special cast exceeded {limit} eligible strikes");
            assert!(
                tries < limit || started.is_some() || fired.is_some(),
                "no special after {tries} eligible strikes"
            );
        }
        let mut pending_cost = None;
        if new_fire {
            let cost_args = calls.get_mut("skill_cost").and_then(|args| args.pop_back());
            let cost = s
                .oracle
                .cost(s.content(), &s.skill(skill), &before[&caster], cost_args);
            before
                .get_mut(&caster)
                .unwrap()
                .change(-i64::from(cost.hp), -i64::from(cost.mp));
            pending_cost = Some((before[&caster].hp, before[&caster].mp));
        }
        if let Some(actual) = result {
            let (fire_tick, fire) = fired.unwrap();
            if budget.is_some() {
                assert!(tries > 0, "special cast was not selected by the NPC strike rule");
            }
            assert_eq!(
                s.tick,
                fire_tick + (f64::from(fire.landing) * 20.0).round() as u64
            );
            assert!(
                actual.entries.iter().any(|entry| entry.target == target),
                "NPC skill missed its intended recipient"
            );
            let (periodic, _) = s.check_landing(&fire, &actual, before, calls).await;
            s.check_periodic(&fire, s.tick, periodic).await;
            return;
        }
        if let Some(expected) = pending_cost {
            let actor = s.actor(caster).await;
            assert_eq!((actor.hp, actor.mp), expected, "NPC projectile cost");
        }
        s.oracle.strike(&mut calls);
        if budget.is_some() && fired.is_none() && target == s.a.id {
            let actor = s.actor(target).await;
            assert!(actor.hp > 0, "A died during the special-strike budget");
            if actor.hp < actor.maximum("hp_max") / 2 {
                s.gm(&format!("heal {A}")).await;
            }
        }
    }
    panic!(
        "NPC {caster} did not land skill {skill} on {target} within 4,000 ticks ({tries} eligible strikes)"
    );
}
