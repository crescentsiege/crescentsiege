//! Straight shots (SKS-038, `skills.straight_shots`, Q-2650, T-SKS-17): a shot of motion `point` flies straight to
//! where its target stood at the fire, lands on what it meets, and each projectile of a fan is a landing of its own.

use cs_bot::proto::ProjectileHit;

use super::*;

/// Skill 520: a one-target spell at an enemy flying at 4 m/s, motion `point`, drawing projectile effect 1; 521: the
/// same, `homing`; 522: three projectiles 0.5 rad apart, 6 mp and a 1 s cooldown; 523: as 520 with a fixed 5 m
/// range; 524: as 520 at friends, healing 5 hp; 525: as 520 drawing no projectile. The others deal 5 hp.
const STRAIGHT_SKILLS: &str = "
[[row]]
id = 520
projectile_effect = 1
name = \"test.straight_shot\"
aim = \"target\"
affects = \"enemies\"
range_mode = \"unlimited\"
flight_speed = 4
projectile_motion = \"point\"

[[row]]
id = 521
projectile_effect = 1
name = \"test.homing_shot\"
aim = \"target\"
affects = \"enemies\"
range_mode = \"unlimited\"
flight_speed = 4
projectile_motion = \"homing\"

[[row]]
id = 522
projectile_effect = 1
name = \"test.three_arrows\"
aim = \"target\"
affects = \"enemies\"
range_mode = \"unlimited\"
flight_speed = 4
projectile_count = 3
projectile_spread = 0.5
mp_cost = 6
cooldown = 1

[[row]]
id = 523
projectile_effect = 1
name = \"test.short_shot\"
aim = \"target\"
affects = \"enemies\"
range = 5
flight_speed = 4

[[row]]
id = 524
projectile_effect = 1
name = \"test.friend_shot\"
aim = \"target\"
affects = \"friends\"
range_mode = \"unlimited\"
flight_speed = 4

[[row]]
id = 525
name = \"test.unseen_shot\"
aim = \"target\"
affects = \"enemies\"
range_mode = \"unlimited\"
flight_speed = 4
";

const STRAIGHT_EFFECTS: &str = "
[[row]]
skill = 520
order = 0
kind = \"spell\"
hit_mode = \"always\"
amount = -5

[[row]]
skill = 521
order = 0
kind = \"spell\"
hit_mode = \"always\"
amount = -5

[[row]]
skill = 522
order = 0
kind = \"spell\"
hit_mode = \"always\"
amount = -5

[[row]]
skill = 523
order = 0
kind = \"spell\"
hit_mode = \"always\"
amount = -5

[[row]]
skill = 524
order = 0
kind = \"spell\"
hit_mode = \"always\"
amount = 5

[[row]]
skill = 525
order = 0
kind = \"spell\"
hit_mode = \"always\"
amount = -5
";

/// With `straight_shots`, `ground_hit_radius` is 0.5 m: a projectile meets the arena's monsters (radius 2.5 m) up to
/// 3 m off its line.
const STRAIGHT: &str = "straight_shots = true\nground_hit_radius = 0.5";

async fn straight_arena(settings: &str) -> Arena {
    let skills = format!(
        "{}\n{}\n{STRAIGHT_SKILLS}",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let effects = format!(
        "{}\n{}\n{STRAIGHT_EFFECTS}",
        include_str!("../../zone/skills_cast_effects.toml"),
        include_str!("../../zone/skills_effects_rows.toml"),
    );
    // The projectile effect the shots draw (row 1).
    let files = [
        ("tables/skills.toml", skills.as_str()),
        ("tables/skill_effects.toml", effects.as_str()),
        ("tables/effects.toml", "[[row]]\nid = 1\n"),
    ];
    let extras = ArenaExtras {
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

fn effects_of(messages: &[ServerMessage], cast: u32) -> Vec<&SkillEffect> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::SkillEffect(effect) if effect.cast == cast => Some(effect),
            _ => None,
        })
        .collect()
}

/// Each landing of a cast as (projectile, blocked, the targets it took hp from).
fn landings(messages: &[ServerMessage], cast: u32) -> Vec<(Option<u8>, bool, Vec<EntityId>)> {
    effects_of(messages, cast)
        .into_iter()
        .map(|effect| {
            let hurt = effect
                .entries
                .iter()
                .filter(|entry| entry.hp < 0)
                .map(|entry| entry.target)
                .collect();
            (effect.projectile, effect.blocked, hurt)
        })
        .collect()
}

fn report(a: &Arena, cast: u32, target: Option<EntityId>, point: [f32; 3], projectile: u8) {
    a.caster
        .projectile_hit(ProjectileHit {
            cast,
            target,
            point,
            projectile,
        })
        .unwrap();
}

async fn hp(a: &Arena, id: EntityId) -> u32 {
    let Reply::Npc { hp, .. } = a.command(Command::Inspect(id)).await else {
        unreachable!()
    };
    hp
}

async fn spawn(a: &Arena, at: [f32; 3]) -> EntityId {
    let Reply::Spawned(spawned) = a.command(Command::SpawnCopy { template: 1, at }).await else {
        unreachable!()
    };
    a.command(Command::MoveNpc(spawned, at)).await;
    spawned
}

/// T-SKS-17 (SKS-038, Q-2650): with `straight_shots`, a client that reports nothing gets the server's decision
/// `skills.straight_wait` (1 s, 20 ticks) after the landing: a target that stands still (4 m, a 1 s flight) is hit,
/// with the projectile's index; one that steps 4 m aside during the flight is not and keeps its hp (`blocked`, no
/// entries). A report naming it where it now stands, off the line, is ignored.
#[tokio::test]
async fn t_sks_17_a_straight_shot_misses_a_target_that_stepped_aside() {
    let _timed = Timed::start("t_sks_17_stepped_aside");
    let mut a = straight_arena(STRAIGHT).await;
    let full = hp(&a, a.npc).await;

    a.caster.skill_cast(request(520, Some(a.npc), None)).unwrap();
    let shot = fire(&mut a.caster, 520).await;
    assert_eq!(shot.landing, 1.0);
    a.tick(39).await;
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    a.tick(1).await;
    let messages = drain(&mut a).await;
    assert_eq!(
        landings(&messages, shot.cast),
        [(Some(0), false, vec![a.npc])],
        "{messages:#?}"
    );
    assert_eq!(hp(&a, a.npc).await, full - 5);

    a.caster.skill_cast(request(520, Some(a.npc), None)).unwrap();
    let shot = fire(&mut a.caster, 520).await;
    let aside = [10.0, 0.0, 8.0];
    a.command(Command::MoveNpc(a.npc, aside)).await;
    a.tick(20).await;
    report(&a, shot.cast, Some(a.npc), aside, 0);
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    a.tick(20).await;
    let messages = drain(&mut a).await;
    assert_eq!(
        landings(&messages, shot.cast),
        [(Some(0), true, vec![])],
        "{messages:#?}"
    );
    assert!(effects_of(&messages, shot.cast)[0].entries.is_empty());
    assert_eq!(hp(&a, a.npc).await, full - 5);
    a.server.shutdown().await.unwrap();
}

/// T-SKS-17 (SKS-038, Q-2650): a report naming another enemy standing in the line (B, 5 m out: a 25 tick flight)
/// lands the projectile on it instead of the target, once within `skills.hit_report_early` (6 ticks) of the flight
/// time to it; one earlier is ignored, as are reports naming a friend or an unattackable NPC on the line and a dead
/// enemy. With a 5 m range, an enemy on the line 8.5 m out is past the reach plus 3 m and is ignored; the timer then
/// lands on the target.
#[tokio::test]
async fn t_sks_17_a_straight_shot_lands_on_another_enemy_in_its_line() {
    let _timed = Timed::start("t_sks_17_another_enemy");
    let mut a = straight_arena(STRAIGHT).await;
    a.command(Command::MoveNpc(a.npc, [15.0, 0.0, 4.0])).await;
    let beside = spawn(&a, [11.0, 0.0, 4.0]).await;
    let dead = spawn(&a, [12.0, 0.0, 4.0]).await;
    a.command(Command::Kill(dead)).await;
    let (target_hp, beside_hp) = (hp(&a, a.npc).await, hp(&a, beside).await);

    a.caster.skill_cast(request(520, Some(a.npc), None)).unwrap();
    let shot = fire(&mut a.caster, 520).await;
    assert_eq!(shot.landing, 2.25);
    a.tick(18).await;
    report(&a, shot.cast, Some(beside), [11.0, 0.0, 4.0], 0);
    assert!(
        effects_of(&drain(&mut a).await, shot.cast).is_empty(),
        "too early"
    );
    a.tick(1).await;
    report(&a, shot.cast, Some(a.peer), [9.0, 0.0, 4.0], 0);
    report(&a, shot.cast, Some(a.passive), [6.0, 0.0, 5.0], 0);
    report(&a, shot.cast, Some(dead), [12.0, 0.0, 4.0], 0);
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    report(&a, shot.cast, Some(beside), [11.0, 0.0, 4.0], 0);
    let messages = drain(&mut a).await;
    assert_eq!(
        landings(&messages, shot.cast),
        [(Some(0), false, vec![beside])],
        "{messages:#?}"
    );
    assert_eq!(hp(&a, beside).await, beside_hp - 5);
    assert_eq!(hp(&a, a.npc).await, target_hp);
    // The projectile has landed: its timer brings nothing more.
    a.tick(70).await;
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());

    a.command(Command::MoveNpc(a.npc, [10.0, 0.0, 4.0])).await;
    let far = spawn(&a, [14.5, 0.0, 4.0]).await;
    a.caster.skill_cast(request(523, Some(a.npc), None)).unwrap();
    let shot = fire(&mut a.caster, 523).await;
    a.tick(38).await;
    report(&a, shot.cast, Some(far), [14.5, 0.0, 4.0], 0);
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    a.tick(2).await;
    let messages = drain(&mut a).await;
    assert_eq!(
        landings(&messages, shot.cast),
        [(Some(0), false, vec![a.npc])],
        "{messages:#?}"
    );
    a.server.shutdown().await.unwrap();
}

/// T-SKS-17 (SKS-038, Q-2650): only `point` shots fly straight. A homing shot at the same target stepping 4 m aside
/// follows it and hits at its landing, as one landing without a projectile index.
#[tokio::test]
async fn t_sks_17_a_homing_shot_follows_a_moving_target() {
    let _timed = Timed::start("t_sks_17_homing");
    let mut a = straight_arena(STRAIGHT).await;
    a.caster.skill_cast(request(521, Some(a.npc), None)).unwrap();
    let shot = fire(&mut a.caster, 521).await;
    a.command(Command::MoveNpc(a.npc, [10.0, 0.0, 8.0])).await;
    a.tick(19).await;
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    a.tick(1).await;
    let messages = drain(&mut a).await;
    assert_eq!(
        landings(&messages, shot.cast),
        [(None, false, vec![a.npc])],
        "{messages:#?}"
    );
    a.server.shutdown().await.unwrap();
}

/// T-SKS-17 (SKS-038, Q-2650): a three-projectile skill next to a large target gives three `SkillEffect`s,
/// `projectile` 0, 1 and 2, each landing its own 5 hp; the cost (6 mp) and the cooldown are taken once, with one
/// `SkillFire`. At 9 m the fan's outer projectiles pass more than 3 m beside the target: one hit and two misses.
#[tokio::test]
async fn t_sks_17_each_arrow_of_a_fan_lands_on_its_own() {
    let _timed = Timed::start("t_sks_17_fan");
    let mut a = straight_arena(STRAIGHT).await;
    let full = hp(&a, a.npc).await;
    assert_eq!(a.mp().await, 50);

    a.caster.skill_cast(request(522, Some(a.npc), None)).unwrap();
    let shot = fire(&mut a.caster, 522).await;
    assert_eq!((shot.landing, shot.cooldown), (1.0, Some(1.0)));
    assert_eq!(a.mp().await, 44);
    a.tick(40).await;
    let messages = drain(&mut a).await;
    assert_eq!(
        landings(&messages, shot.cast),
        [
            (Some(0), false, vec![a.npc]),
            (Some(1), false, vec![a.npc]),
            (Some(2), false, vec![a.npc]),
        ],
        "{messages:#?}"
    );
    let fires = messages
        .iter()
        .filter(|message| matches!(message, ServerMessage::SkillFire(_)))
        .count();
    assert_eq!(fires, 0, "one SkillFire, before the landings");
    assert_eq!(hp(&a, a.npc).await, full - 15);
    assert_eq!(a.mp().await, 44);

    a.command(Command::MoveNpc(a.npc, [15.0, 0.0, 4.0])).await;
    a.caster.skill_cast(request(522, Some(a.npc), None)).unwrap();
    let shot = fire(&mut a.caster, 522).await;
    assert_eq!(shot.landing, 2.25);
    assert_eq!(a.mp().await, 38);
    a.tick(65).await;
    let messages = drain(&mut a).await;
    assert_eq!(
        landings(&messages, shot.cast),
        [
            (Some(0), true, vec![]),
            (Some(1), false, vec![a.npc]),
            (Some(2), true, vec![]),
        ],
        "{messages:#?}"
    );
    assert_eq!(hp(&a, a.npc).await, full - 20);
    a.server.shutdown().await.unwrap();
}

/// T-SKS-17 (SKS-038, Q-2650): without `straight_shots` a `point` shot follows its target as before, and a
/// three-projectile skill lands once, with no projectile index.
#[tokio::test]
async fn t_sks_17_without_straight_shots_a_shot_follows_and_lands_once() {
    let _timed = Timed::start("t_sks_17_off");
    let mut a = straight_arena("ground_hit_radius = 0.5").await;
    a.caster.skill_cast(request(520, Some(a.npc), None)).unwrap();
    let shot = fire(&mut a.caster, 520).await;
    a.command(Command::MoveNpc(a.npc, [10.0, 0.0, 8.0])).await;
    a.tick(20).await;
    let messages = drain(&mut a).await;
    assert_eq!(
        landings(&messages, shot.cast),
        [(None, false, vec![a.npc])],
        "{messages:#?}"
    );

    a.command(Command::MoveNpc(a.npc, [10.0, 0.0, 4.0])).await;
    a.caster.skill_cast(request(522, Some(a.npc), None)).unwrap();
    let shot = fire(&mut a.caster, 522).await;
    a.tick(20).await;
    let messages = drain(&mut a).await;
    assert_eq!(
        landings(&messages, shot.cast),
        [(None, false, vec![a.npc])],
        "{messages:#?}"
    );
    a.server.shutdown().await.unwrap();
}

/// SKS-038 (Q-2661): only a shot at a target the caster may attack flies straight. With `straight_shots`, a
/// point-motion cast at a friend (the other player, 3 m away: a 15 tick flight) lands once, at its computed time, on
/// that friend, with no projectile index.
#[tokio::test]
async fn sks_038_q_2661_a_shot_at_a_friend_lands_once_at_its_time() {
    let _timed = Timed::start("sks_038_q_2661_friend");
    let mut a = straight_arena(STRAIGHT).await;
    a.caster.skill_cast(request(524, Some(a.peer), None)).unwrap();
    let shot = fire(&mut a.caster, 524).await;
    assert_eq!(shot.landing, 0.75);
    a.tick(14).await;
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    a.tick(1).await;
    let messages = drain(&mut a).await;
    let landed = effects_of(&messages, shot.cast);
    assert_eq!(landed.len(), 1, "{messages:#?}");
    assert_eq!(landed[0].projectile, None);
    assert!(!landed[0].blocked);
    let targets: Vec<_> = landed[0].entries.iter().map(|entry| entry.target).collect();
    assert_eq!(targets, [a.peer], "{:?}", landed[0]);
    a.tick(40).await;
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    a.server.shutdown().await.unwrap();
}

/// SKS-038 (Q-2661): a flying skill that draws no `projectile_effect`, which no client reports, is no straight shot:
/// with `straight_shots` it lands at its computed time (4 m, 20 ticks), following its target, with no index.
#[tokio::test]
async fn sks_038_q_2661_a_skill_drawing_no_projectile_lands_at_its_time() {
    let _timed = Timed::start("sks_038_q_2661_unseen");
    let mut a = straight_arena(STRAIGHT).await;
    a.caster.skill_cast(request(525, Some(a.npc), None)).unwrap();
    let shot = fire(&mut a.caster, 525).await;
    assert_eq!(shot.landing, 1.0);
    a.command(Command::MoveNpc(a.npc, [10.0, 0.0, 8.0])).await;
    a.tick(19).await;
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    a.tick(1).await;
    let messages = drain(&mut a).await;
    assert_eq!(
        landings(&messages, shot.cast),
        [(None, false, vec![a.npc])],
        "{messages:#?}"
    );
    a.tick(40).await;
    assert!(effects_of(&drain(&mut a).await, shot.cast).is_empty());
    a.server.shutdown().await.unwrap();
}
