//! A flight's landing: a ground cast's projectile that meets an enemy (SKS-038,
//! `skills.ground_flight_hits`, Q-2464) and costs taken at the landing (SKS-036,
//! `skill_cost.at_landing`, Q-2465).

use cs_bot::proto::ProjectileHit;

use super::*;

/// Skill 500: a ground cast flying at 4 m/s that harms every enemy within 5.5 m of its aim point.
/// Skills 510 and 513: one-target spells at an enemy flying at 4 m/s (510 with a 0.5 s cooldown);
/// 512: one landing at fire. `skill_cost` gives 510, 512 and 513 `at_landing`.
const LANDING_SKILLS: &str = "
[[row]]
id = 500
name = \"test.ground_meets\"
aim = \"ground\"
affects = \"enemies\"
range_mode = \"unlimited\"
flight_speed = 4

[[row]]
id = 510
name = \"test.landing_cost\"
aim = \"target\"
affects = \"enemies\"
range_mode = \"unlimited\"
flight_speed = 4
cooldown = 0.5

[[row]]
id = 512
name = \"test.landing_cost_at_fire\"
aim = \"target\"
affects = \"enemies\"
range_mode = \"unlimited\"

[[row]]
id = 513
name = \"test.landing_cost_small\"
aim = \"target\"
affects = \"enemies\"
range_mode = \"unlimited\"
flight_speed = 4
";

const LANDING_EFFECTS: &str = "
[[row]]
skill = 500
order = 0
kind = \"spell\"
hit_mode = \"always\"
amount = -5
radius = 5.5

[[row]]
skill = 510
order = 0
kind = \"spell\"
hit_mode = \"always\"
amount = -5

[[row]]
skill = 512
order = 0
kind = \"spell\"
hit_mode = \"always\"
amount = -1

[[row]]
skill = 513
order = 0
kind = \"spell\"
hit_mode = \"always\"
amount = -5
";

const LANDING_RULES: &str = "rules.skill_cost = function(caster, skill)
    if skill.id == 510 then return {mp = 5, hp = 0, item_count = 0, at_landing = true} end
    if skill.id == 512 then return {mp = 41, hp = 0, item_count = 0, at_landing = true} end
    if skill.id == 513 then return {mp = 1, hp = 0, item_count = 0, at_landing = true} end
    return {mp = skill.mp_cost, hp = skill.hp_cost, item_count = skill.item_count}
end
";

/// The aim point of skill 500: 8 m from the caster, a 2 s (40 tick) flight.
const AIM: [f32; 3] = [14.0, 0.0, 4.0];

async fn landing_arena(settings: &str) -> Arena {
    let skills = format!(
        "{}\n{}\n{LANDING_SKILLS}",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let effects = format!(
        "{}\n{}\n{LANDING_EFFECTS}",
        include_str!("../../zone/skills_cast_effects.toml"),
        include_str!("../../zone/skills_effects_rows.toml"),
    );
    let files = [
        ("tables/skills.toml", skills.as_str()),
        ("tables/skill_effects.toml", effects.as_str()),
    ];
    let extras = ArenaExtras {
        rules: LANDING_RULES,
        settings,
        files: &files,
        ..ArenaExtras::default()
    };
    Arena::configured(1, false, false, false, None, extras).await
}

/// Every message the zone queued for the caster before a `TargetHp` round trip on the passive NPC.
async fn drain(a: &mut Arena) -> Vec<ServerMessage> {
    let barrier = a.passive;
    a.caster.target_hp(barrier).unwrap();
    timeout(WATCHDOG, async {
        let mut seen = Vec::new();
        loop {
            let message = a.caster.recv_without_social_notices().await.unwrap();
            if matches!(&message, ServerMessage::TargetHp(reply) if reply.id == barrier) {
                return seen;
            }
            seen.push(message);
        }
    })
    .await
    .expect("drain did not receive its TargetHp reply")
}

/// As [`drain`], through the session (an unknown GM command), which answers a dead caster too.
async fn drain_session(a: &mut Arena) -> Vec<ServerMessage> {
    a.caster.gm_command("unit-test-barrier").unwrap();
    timeout(WATCHDOG, async {
        let mut seen = Vec::new();
        loop {
            let message = a.caster.recv_without_social_notices().await.unwrap();
            if matches!(message, ServerMessage::GmResult(_)) {
                return seen;
            }
            seen.push(message);
        }
    })
    .await
    .expect("drain did not receive its GM reply")
}

fn effects_of(messages: &[ServerMessage], cast: u32) -> Vec<&SkillEffect> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::SkillEffect(effect) if effect.cast == cast => Some(effect),
            _ => None,
        })
        .collect()
}

/// The hurt targets of a landing, sorted.
fn hurt(effect: &SkillEffect) -> Vec<EntityId> {
    let mut targets: Vec<_> = effect
        .entries
        .iter()
        .filter(|entry| entry.hp < 0)
        .map(|entry| entry.target)
        .collect();
    targets.sort_unstable();
    targets
}

fn report(a: &Arena, cast: u32, target: Option<EntityId>, point: [f32; 3]) {
    a.caster
        .projectile_hit(ProjectileHit {
            cast,
            target,
            point,
            projectile: 0,
        })
        .unwrap();
}

/// Enemy A (the arena's monster) on the line, 3 m out (a 0.75 s, 15 tick flight to it); enemy B
/// 2 m from the aim point, 1.5 m off the line; enemy C 6 m off the line (more than
/// `skills.ground_hit_radius` 2 m + its 2.5 m radius). A and B are in the 5.5 m area, C is not.
async fn ground_field(a: &Arena) -> [EntityId; 3] {
    a.command(Command::MoveNpc(a.npc, [9.0, 0.0, 4.0])).await;
    let mut ids = [a.npc, 0, 0];
    for (id, at) in ids[1..].iter_mut().zip([[14.0, 0.0, 6.0], [9.0, 0.0, 10.0]]) {
        let Reply::Spawned(spawned) = a.command(Command::SpawnCopy { template: 1, at }).await else {
            unreachable!()
        };
        a.command(Command::MoveNpc(spawned, at)).await;
        *id = spawned;
    }
    ids
}

/// SKS-038 (Q-2464): with `skills.ground_flight_hits = first`, a ground cast's report naming an
/// enemy near the line lands at once on that one alone (B, in the area too, is unhurt), within
/// `skills.hit_report_early` of the flight time to it (15 ticks; one 13 ticks early is ignored).
/// A report naming an enemy off the line, or a friend (the other player, on the line), is ignored
/// and the timer lands the cast on the area; a report without a target at the aim point lands it
/// on the area at once.
#[tokio::test]
async fn sks_038_q_2464_a_ground_cast_that_meets_an_enemy_lands_on_it_alone() {
    let _timed = Timed::start("sks_038_q_2464_first");
    let mut a = landing_arena("ground_flight_hits = 'first'").await;
    let [enemy, beside, off_line] = ground_field(&a).await;
    let mut area = vec![enemy, beside];
    area.sort_unstable();

    a.caster.skill_cast(request(500, None, Some(AIM))).unwrap();
    let shot = fire(&mut a.caster, 500).await;
    assert_eq!(shot.landing, 2.0);
    a.tick(2).await;
    report(&a, shot.cast, Some(enemy), [9.0, 0.0, 4.0]);
    assert!(
        effects_of(&drain(&mut a).await, shot.cast).is_empty(),
        "too early"
    );
    a.tick(8).await;
    report(&a, shot.cast, Some(enemy), [9.0, 0.0, 4.0]);
    let messages = drain(&mut a).await;
    let landed = effects_of(&messages, shot.cast);
    assert_eq!(landed.len(), 1, "{messages:#?}");
    assert!(!landed[0].blocked);
    assert_eq!(landed[0].point, Some(AIM));
    assert_eq!(hurt(landed[0]), [enemy], "{:?}", landed[0]);
    // The flight has landed: its timer brings nothing more.
    a.tick(40).await;
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());

    // Off the line, or a friend: ignored; the timer lands it on the area.
    a.caster.skill_cast(request(500, None, Some(AIM))).unwrap();
    let shot = fire(&mut a.caster, 500).await;
    a.tick(10).await;
    report(&a, shot.cast, Some(off_line), [9.0, 0.0, 10.0]);
    report(&a, shot.cast, Some(a.peer), [9.0, 0.0, 4.0]);
    report(&a, shot.cast, Some(a.passive), [6.0, 0.0, 5.0]);
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    a.tick(29).await;
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    a.tick(1).await;
    let messages = drain(&mut a).await;
    let landed = effects_of(&messages, shot.cast);
    assert_eq!(landed.len(), 1, "{messages:#?}");
    assert_eq!(hurt(landed[0]), area, "{:?}", landed[0]);

    // A report without a target at the aim point: the area, at once.
    a.caster.skill_cast(request(500, None, Some(AIM))).unwrap();
    let shot = fire(&mut a.caster, 500).await;
    a.tick(35).await;
    report(&a, shot.cast, None, AIM);
    let messages = drain(&mut a).await;
    let landed = effects_of(&messages, shot.cast);
    assert_eq!(landed.len(), 1, "{messages:#?}");
    assert!(!landed[0].blocked);
    assert_eq!(hurt(landed[0]), area, "{:?}", landed[0]);
    a.server.shutdown().await.unwrap();
}

/// SKS-038 (Q-2464): only the caster's client reports a cast's hit. Another player's report for the
/// caster's ground cast, naming the enemy on the line in time, is ignored: the timer lands the cast on
/// the area.
#[tokio::test]
async fn sks_038_q_2464_a_hit_report_from_another_player_is_ignored() {
    let _timed = Timed::start("sks_038_q_2464_other_reporter");
    let mut a = landing_arena("ground_flight_hits = 'first'").await;
    let [enemy, beside, _] = ground_field(&a).await;
    let mut area = vec![enemy, beside];
    area.sort_unstable();
    a.caster.skill_cast(request(500, None, Some(AIM))).unwrap();
    let shot = fire(&mut a.caster, 500).await;
    a.tick(10).await;
    a.observer
        .projectile_hit(ProjectileHit {
            cast: shot.cast,
            target: Some(enemy),
            point: [9.0, 0.0, 4.0],
            projectile: 0,
        })
        .unwrap();
    // The observer's own round trip: its report has been handled.
    let barrier = a.passive;
    a.observer.target_hp(barrier).unwrap();
    timeout(WATCHDOG, async {
        loop {
            let message = a.observer.recv_without_social_notices().await.unwrap();
            if matches!(&message, ServerMessage::TargetHp(reply) if reply.id == barrier) {
                break;
            }
        }
    })
    .await
    .expect("no TargetHp reply for the observer");
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    a.tick(30).await;
    let messages = drain(&mut a).await;
    let landed = effects_of(&messages, shot.cast);
    assert_eq!(landed.len(), 1, "{messages:#?}");
    assert_eq!(hurt(landed[0]), area, "{:?}", landed[0]);
    a.server.shutdown().await.unwrap();
}

/// SKS-038: a report naming the cast's target within `skills.hit_report_early` (0.3 s, 6 ticks) of
/// the landing, here exactly 6 ticks before it, lands a targeted flight at once; one naming another
/// entity is ignored.
#[tokio::test]
async fn sks_038_a_report_naming_the_target_lands_a_targeted_flight_early() {
    let _timed = Timed::start("sks_038_target_report");
    let mut a = landing_arena("").await;
    a.caster.skill_cast(request(510, Some(a.npc), None)).unwrap();
    let shot = fire(&mut a.caster, 510).await;
    assert_eq!(shot.landing, 1.0);
    a.tick(14).await;
    report(&a, shot.cast, Some(a.passive), [4.0, 0.0, 4.0]);
    assert!(
        effects_of(&drain(&mut a).await, shot.cast).is_empty(),
        "another entity"
    );
    report(&a, shot.cast, Some(a.npc), [4.0, 0.0, 4.0]);
    let messages = drain(&mut a).await;
    let landed = effects_of(&messages, shot.cast);
    assert_eq!(landed.len(), 1, "{messages:#?}");
    assert!(!landed[0].blocked);
    assert_eq!(hurt(landed[0]), [a.npc], "{:?}", landed[0]);
    a.tick(10).await;
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    a.server.shutdown().await.unwrap();
}

/// SKS-038 (Q-2464): a report naming an enemy more than `skills.ground_hit_radius` plus its radius off
/// the line is ignored even once the flight time to it (C: 6.7 m from the fire, 34 ticks) has
/// passed; the timer lands the cast on the area (40 ticks). One exactly that far off (D: 2 m + its
/// 2.5 m radius, 4.5 m off the line) is at most that far: the cast lands on it alone; one 4.8 m off is not.
#[tokio::test]
async fn sks_038_q_2464_a_report_naming_an_enemy_off_the_line_is_ignored_when_due() {
    let _timed = Timed::start("sks_038_q_2464_off_line_due");
    let mut a = landing_arena("ground_flight_hits = 'first'").await;
    let [enemy, beside, off_line] = ground_field(&a).await;
    let mut area = vec![enemy, beside];
    area.sort_unstable();
    a.caster.skill_cast(request(500, None, Some(AIM))).unwrap();
    let shot = fire(&mut a.caster, 500).await;
    a.tick(36).await;
    report(&a, shot.cast, Some(off_line), [9.0, 0.0, 10.0]);
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    a.tick(4).await;
    let messages = drain(&mut a).await;
    let landed = effects_of(&messages, shot.cast);
    assert_eq!(landed.len(), 1, "{messages:#?}");
    assert_eq!(hurt(landed[0]), area, "{:?}", landed[0]);

    let at = [10.0, 0.0, 8.5];
    let Reply::Spawned(limit) = a.command(Command::SpawnCopy { template: 1, at }).await else {
        unreachable!()
    };
    a.command(Command::MoveNpc(limit, at)).await;
    a.caster.skill_cast(request(500, None, Some(AIM))).unwrap();
    let shot = fire(&mut a.caster, 500).await;
    a.tick(36).await;
    report(&a, shot.cast, Some(limit), at);
    let messages = drain(&mut a).await;
    let landed = effects_of(&messages, shot.cast);
    assert_eq!(landed.len(), 1, "{messages:#?}");
    assert_eq!(hurt(landed[0]), [limit], "{:?}", landed[0]);

    // E: 4.8 m off the line, past 2 m + 2.5 m: ignored; the timer lands the cast on the area.
    let at = [10.0, 0.0, 8.8];
    let Reply::Spawned(past) = a.command(Command::SpawnCopy { template: 1, at }).await else {
        unreachable!()
    };
    a.command(Command::MoveNpc(past, at)).await;
    a.caster.skill_cast(request(500, None, Some(AIM))).unwrap();
    let shot = fire(&mut a.caster, 500).await;
    a.tick(36).await;
    report(&a, shot.cast, Some(past), at);
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    a.tick(4).await;
    let messages = drain(&mut a).await;
    let landed = effects_of(&messages, shot.cast);
    assert_eq!(landed.len(), 1, "{messages:#?}");
    assert!(hurt(landed[0]).contains(&enemy), "{:?}", landed[0]);
    a.server.shutdown().await.unwrap();
}

/// SKS-038 (Q-2464): with `skills.ground_flight_hits = aim` (the default) a ground cast's report
/// naming an enemy is ignored, as before: the timer lands it on the area.
#[tokio::test]
async fn sks_038_q_2464_with_aim_a_ground_cast_ignores_a_report_naming_an_enemy() {
    let _timed = Timed::start("sks_038_q_2464_aim");
    let mut a = landing_arena("").await;
    let [enemy, beside, _] = ground_field(&a).await;
    let mut area = vec![enemy, beside];
    area.sort_unstable();
    a.caster.skill_cast(request(500, None, Some(AIM))).unwrap();
    let shot = fire(&mut a.caster, 500).await;
    a.tick(12).await;
    report(&a, shot.cast, Some(enemy), [9.0, 0.0, 4.0]);
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    a.tick(28).await;
    let messages = drain(&mut a).await;
    let landed = effects_of(&messages, shot.cast);
    assert_eq!(landed.len(), 1, "{messages:#?}");
    assert_eq!(hurt(landed[0]), area, "{:?}", landed[0]);
    a.server.shutdown().await.unwrap();
}

async fn npc_hp(a: &Arena) -> u32 {
    let Reply::Npc { hp, .. } = a.command(Command::Inspect(a.npc)).await else {
        unreachable!()
    };
    hp
}

/// The caster's own mana in each `SelfStats`, and each `SkillFire`, `SkillFailed` and
/// `SkillEffect`, in order.
fn cost_order(messages: &[ServerMessage]) -> Vec<String> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::SelfStats(stats) => Some(format!("mp {}", stats.mp)),
            ServerMessage::SkillFire(fire) => Some(format!("fire {}", fire.skill)),
            ServerMessage::SkillFailed(failed) => Some(format!("failed {:?}", failed.code)),
            ServerMessage::SkillEffect(effect) => Some(format!(
                "effect {}{}",
                effect.entries.len(),
                if effect.blocked { " blocked" } else { "" }
            )),
            _ => None,
        })
        .collect()
}

/// SKS-036 (Q-2465): with `skill_cost.at_landing` a cast with a flight (4 m at 4 m/s, 20 ticks)
/// is checked at fire and pays at the landing: the mana is unchanged at fire, where its cooldown
/// starts, and the caster's vitals with the cost come just before the `SkillEffect`. A flight that
/// a report blocks costs nothing. A caster that can no longer pay by then (a cast that landed at
/// fire, where the flag changes nothing, spent the mana) gets `SkillFailed { no_mp }` and an empty
/// `SkillEffect`, and the target is unhurt. A caster dead by the landing pays nothing; the landing
/// still applies.
#[tokio::test]
async fn sks_036_q_2465_an_at_landing_cost_is_taken_with_the_landing() {
    let _timed = Timed::start("sks_036_q_2465");
    let mut a = landing_arena("").await;
    let full = a.mp().await;
    assert_eq!(full, 50);

    a.caster.skill_cast(request(510, Some(a.npc), None)).unwrap();
    let shot = fire(&mut a.caster, 510).await;
    assert_eq!((shot.landing, shot.cooldown), (1.0, Some(0.5)));
    let at_fire = drain(&mut a).await;
    assert!(cost_order(&at_fire).is_empty(), "{at_fire:#?}");
    assert_eq!(a.mp().await, full);
    a.tick(19).await;
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    a.tick(1).await;
    let landing = drain(&mut a).await;
    assert_eq!(cost_order(&landing), ["mp 45", "effect 1"], "{landing:#?}");
    assert_eq!(a.mp().await, 45);

    // Blocked: no cost.
    a.caster.skill_cast(request(510, Some(a.npc), None)).unwrap();
    let blocked = fire(&mut a.caster, 510).await;
    report(&a, blocked.cast, None, [8.0, 0.0, 4.0]);
    let messages = drain(&mut a).await;
    assert_eq!(cost_order(&messages), ["effect 0 blocked"], "{messages:#?}");
    a.tick(20).await;
    assert!(cost_order(&drain(&mut a).await).is_empty());
    assert_eq!(a.mp().await, 45);

    // Too little by the landing: 512 lands at fire and pays its 41 there, leaving 4 of the 5.
    let before = npc_hp(&a).await;
    a.caster.skill_cast(request(510, Some(a.npc), None)).unwrap();
    let short = fire(&mut a.caster, 510).await;
    a.caster.skill_cast(request(512, Some(a.npc), None)).unwrap();
    let messages = drain(&mut a).await;
    assert_eq!(
        cost_order(&messages),
        ["fire 512", "mp 4", "effect 1"],
        "{messages:#?}"
    );
    a.tick(20).await;
    let messages = drain(&mut a).await;
    assert_eq!(
        cost_order(&messages),
        ["failed NoMp", "effect 0"],
        "{messages:#?}"
    );
    assert!(effects_of(&messages, short.cast)[0].entries.is_empty());
    assert_eq!(a.mp().await, 4);
    assert_eq!(npc_hp(&a).await, before - 1, "only 512's 1 hp");

    // Dead by the landing: nothing taken, and the landing applies.
    a.caster.skill_cast(request(513, Some(a.npc), None)).unwrap();
    let late = fire(&mut a.caster, 513).await;
    a.command(Command::Kill(a.owner)).await;
    let dead = a.mp().await;
    a.tick(20).await;
    let messages = drain_session(&mut a).await;
    let landed = effects_of(&messages, late.cast);
    assert_eq!(landed.len(), 1, "{messages:#?}");
    assert_eq!(hurt(landed[0]), [a.npc]);
    assert_eq!(a.mp().await, dead);
    a.server.shutdown().await.unwrap();
}
