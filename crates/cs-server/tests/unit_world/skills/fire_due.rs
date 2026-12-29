//! A player's cast fires at the moment it is due, between ticks, and what a fire times counts from
//! the fire's own moment (SKS-034, Q-2534). The zone's between-ticks fire runs here through
//! `CombatTestCommand::FireDue`, the test clock's stand-in for its timer: manual ticks have no wall
//! clock, so without it their casts fire on the boundary as before.

use std::time::Duration;

use super::*;

/// The requests of these tests arrive 17 ms after their tick's boundary.
const LATE: Duration = Duration::from_millis(17);

const SKILLS: &str = "
[[row]]
id = 401
name = \"test.due\"
aim = \"self\"
affects = \"self\"
cast_time = 0.75

[[row]]
id = 402
name = \"test.due_target\"
aim = \"target\"
affects = \"enemies\"
range = 1
cast_time = 0.75

[[row]]
id = 403
name = \"test.due_cooldown\"
aim = \"self\"
affects = \"self\"
cast_time = 0.75
cooldown = 0.51

[[row]]
id = 404
name = \"test.instant_cooldown\"
aim = \"self\"
affects = \"self\"
cooldown = 1

[[row]]
id = 405
name = \"test.instant_status\"
aim = \"self\"
affects = \"self\"

[[row]]
id = 406
name = \"test.cast_status\"
aim = \"self\"
affects = \"self\"
cast_time = 0.75

[[row]]
id = 407
name = \"test.instant_periodic\"
aim = \"target\"
affects = \"everyone\"
range_mode = \"unlimited\"

[[row]]
id = 408
name = \"test.cast_periodic\"
aim = \"target\"
affects = \"everyone\"
range_mode = \"unlimited\"
cast_time = 0.75

[[row]]
id = 409
name = \"test.due_flight\"
aim = \"target\"
affects = \"enemies\"
range_mode = \"unlimited\"
flight_speed = 4
cast_time = 0.5

[[row]]
id = 410
name = \"test.strike_at_start\"
aim = \"self\"
affects = \"self\"
cast_time = 1
";

const EFFECTS: &str = "
[[row]]
skill = 402
order = 0
kind = \"spell\"
hit_mode = \"always\"
amount = -1

[[row]]
skill = 405
order = 0
kind = \"status\"
status = 1
duration = 0.5

[[row]]
skill = 406
order = 0
kind = \"status\"
status = 1
duration = 0.51

[[row]]
skill = 407
order = 0
kind = \"over_time\"
status = 6
total = -10
duration = 1
interval = 0.5

[[row]]
skill = 408
order = 0
kind = \"over_time\"
status = 6
total = -10
duration = 1.02
interval = 0.51

[[row]]
skill = 409
order = 0
kind = \"spell\"
hit_mode = \"always\"
amount = -1
";

/// The cast arena with the rows above; `global`: a 0.5 s global cooldown; `rules`: added rules.
async fn arena(global: bool, rules: &str) -> Arena {
    let skills = format!(
        "{}\n{}\n{SKILLS}",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let effects = format!(
        "{}\n{}\n{EFFECTS}",
        include_str!("../../zone/skills_cast_effects.toml"),
        include_str!("../../zone/skills_effects_rows.toml"),
    );
    let files = [
        ("tables/skills.toml", skills.as_str()),
        ("tables/skill_effects.toml", effects.as_str()),
    ];
    let extras = ArenaExtras {
        rules,
        files: &files,
        ..ArenaExtras::default()
    };
    Arena::configured(1, false, global, false, None, extras).await
}

impl Arena {
    /// Runs the zone's between-ticks fire `offset` after the current tick's boundary.
    async fn fire_due(&self, offset: Duration) {
        assert!(matches!(
            self.command(Command::FireDue(offset)).await,
            Reply::Applied
        ));
    }

    /// Requests `skill` `LATE` into the current tick; its `SkillCastStart`.
    async fn late_cast(&mut self, skill: u32, target: Option<EntityId>) -> SkillCastStart {
        self.command(Command::RequestOffset(LATE)).await;
        self.caster.skill_cast(request(skill, target, None)).unwrap();
        start(&mut self.caster, skill).await
    }

    /// Requests the instant `skill` `LATE` into the current tick; its `SkillFire`.
    async fn late_instant(&mut self, skill: u32, target: Option<EntityId>) -> SkillFire {
        self.command(Command::RequestOffset(LATE)).await;
        self.caster.skill_cast(request(skill, target, None)).unwrap();
        fire(&mut self.caster, skill).await
    }

    /// No `SkillEffect` of `cast` reaches the caster before a zone round trip.
    async fn no_effect_of(&mut self, cast: u32) {
        zone_barrier(
            &mut self.caster,
            self.npc,
            |message| matches!(message, ServerMessage::SkillEffect(effect) if effect.cast == cast),
        )
        .await;
    }
}

/// The instance IDs a `StatusUpdate` removes.
async fn removed(bot: &mut Bot) -> Vec<u32> {
    status_update(bot).await.removed
}

/// SKS-034 (Q-2534): a player's main cast fires at the moment it is due, between ticks: arriving
/// 17 ms into tick 0 with a 0.75 s cast time it is due 0.767 s after that boundary, 17 ms after
/// boundary 15. The zone's fire then sends its `SkillFire` and `SkillEffect` before tick 16 runs;
/// a run 16 ms after boundary 15 is before the due moment and fires nothing. Old code fired it
/// only in tick 16.
#[tokio::test]
async fn sks_034_q_2534_a_cast_fires_at_its_due_moment_between_ticks() {
    let _timed = Timed::start("sks_034_q_2534_due");
    let mut a = arena(false, "").await;
    let main = a.late_cast(401, None).await;
    a.tick(15).await;
    a.quiet_cast().await;
    a.fire_due(Duration::from_millis(16)).await;
    a.quiet_cast().await;
    a.fire_due(LATE).await;
    let shot = fire(&mut a.caster, 401).await;
    assert_eq!((shot.cast, shot.landing), (main.cast, 0.0));
    effect(&mut a.caster, main.cast).await;
    // The boundary after it fires nothing more.
    a.tick(1).await;
    a.quiet_cast().await;
    a.server.shutdown().await.unwrap();
}

/// SKS-034 (Q-2534): when the zone is busy at the due moment the cast fires right after it, and
/// at the latest on the first tick boundary at or after it, never before. The fire is never run
/// early (16 ms after boundary 15 for a cast due 17 ms after it); a tick that comes first fires it
/// on its boundary as before, and a fire run after that tick fires nothing again. A fire run late,
/// 45 ms after its boundary, still fires before the next tick. Old code fired both on boundary 16
/// and 31 only.
#[tokio::test]
async fn sks_034_q_2534_a_busy_zone_fires_right_after_or_on_the_boundary_never_before() {
    let _timed = Timed::start("sks_034_q_2534_busy");
    let mut a = arena(false, "").await;
    let main = a.late_cast(401, None).await;
    a.tick(15).await;
    a.fire_due(Duration::from_millis(16)).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(fire(&mut a.caster, 401).await.cast, main.cast);
    effect(&mut a.caster, main.cast).await;
    a.fire_due(Duration::from_millis(30)).await;
    a.quiet_cast().await;

    // Asked in tick 16, due 17 ms after boundary 31: the zone's fire comes 45 ms in.
    let late = a.late_cast(401, None).await;
    a.tick(15).await;
    a.quiet_cast().await;
    a.fire_due(Duration::from_millis(45)).await;
    assert_eq!(fire(&mut a.caster, 401).await.cast, late.cast);
    effect(&mut a.caster, late.cast).await;
    a.tick(1).await;
    a.quiet_cast().await;
    a.server.shutdown().await.unwrap();
}

/// SKS-034, SKS-035 (Q-2534): the fire between ticks applies the caster's waiting move reports
/// and runs SKS-035's checks first: a run report sent after boundary 15 and waiting for tick 16
/// interrupts the cast (`moved`) at the due moment, and it never fires. Old code applied it only
/// in tick 16.
#[tokio::test]
async fn sks_034_035_q_2534_waiting_moves_are_applied_and_interrupt_before_the_fire() {
    let _timed = Timed::start("sks_034_q_2534_moves");
    let mut a = arena(false, "").await;
    let main = a.late_cast(401, None).await;
    a.tick(15).await;
    a.caster.move_input(walk(ORIGIN, 1, MoveMode::Run)).unwrap();
    // The barrier is no request that applies moves first (ARCH-082): the report still waits.
    a.quiet_cast().await;
    a.fire_due(LATE).await;
    interrupted(&mut a.caster, main.cast, SkillInterruptedReason::Moved).await;
    a.tick(1).await;
    a.quiet_cast().await;
    a.server.shutdown().await.unwrap();
}

/// SKS-034, SKS-036 (Q-2534): a cast fired between ticks judges its target where it then stands:
/// the target moved out of range after boundary 15 makes the fire at the due moment fail
/// `too_far` (`SkillInterrupted { failed }`); one moved away while the next cast casts and back
/// within range after its last boundary is hit by its fire. Old code judged both in the tick
/// after.
#[tokio::test]
async fn sks_034_036_q_2534_targets_are_judged_where_they_stand_at_the_fire() {
    let _timed = Timed::start("sks_034_q_2534_targets");
    let mut a = arena(false, "").await;
    let npc = a.npc;
    let far = [13.0, 0.0, 4.0];
    a.command(Command::MoveNpc(npc, GROUND)).await;
    let main = a.late_cast(402, Some(npc)).await;
    a.tick(15).await;
    a.command(Command::MoveNpc(npc, far)).await;
    a.quiet_cast().await;
    a.fire_due(LATE).await;
    let refused = failed(&mut a.caster, SkillCode::TooFar).await;
    assert_eq!(refused.cast, Some(main.cast));
    interrupted(&mut a.caster, main.cast, SkillInterruptedReason::Failed).await;

    // Asked within range, moved away while it casts and back after boundary 30.
    a.command(Command::MoveNpc(npc, GROUND)).await;
    let main = a.late_cast(402, Some(npc)).await;
    a.command(Command::MoveNpc(npc, far)).await;
    a.tick(15).await;
    a.command(Command::MoveNpc(npc, GROUND)).await;
    a.quiet_cast().await;
    a.fire_due(LATE).await;
    assert_eq!(fire(&mut a.caster, 402).await.cast, main.cast);
    let landed = effect(&mut a.caster, main.cast).await;
    assert_eq!((landed.entries[0].target, landed.entries[0].hp), (npc, -1));
    a.server.shutdown().await.unwrap();
}

/// SKS-034 (Q-2534): a main cast is due at least 0.05 s after its request. A strike at the start
/// (`fire_at` 0) asked 30 ms into tick 0 is due 80 ms after boundary 0: not on boundary 1, nor 29
/// ms after it, but 30 ms after it. Old code fired it on boundary 1, 20 ms after its request.
#[tokio::test]
async fn sks_034_q_2534_a_main_cast_is_due_at_least_a_twentieth_after_its_request() {
    let _timed = Timed::start("sks_034_q_2534_minimum");
    let rules = "rules.skill_timing = function(caster, skill)
    return {cast_time = skill.cast_time, cooldown = skill.cooldown,
            fire_at = if skill.id == 410 then 0 else 1}
end
";
    let mut a = arena(false, rules).await;
    a.command(Command::RequestOffset(Duration::from_millis(30))).await;
    a.caster.skill_cast(request(410, None, None)).unwrap();
    let main = start(&mut a.caster, 410).await;
    assert_eq!(main.cast_time, 1.0);
    a.tick(1).await;
    a.quiet_cast().await;
    a.fire_due(Duration::from_millis(29)).await;
    a.quiet_cast().await;
    a.fire_due(Duration::from_millis(30)).await;
    assert_eq!(fire(&mut a.caster, 410).await.cast, main.cast);
    effect(&mut a.caster, main.cast).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-034, SKS-037 (Q-2534): cooldowns count from the fire's own moment, an instant cast's
/// included, and end on the first boundary at or after it + their time. The instant 1 s cooldown
/// fired 17 ms into tick 0 ends on boundary 21 (old code: 20), and the 0.5 s global cooldown it
/// starts on boundary 11 (old code: 10): another main skill is refused until then (and started
/// then, and cancelled, which starts no cooldown). The 0.75 s cast asked 17 ms into tick 31 fires
/// 17 ms after boundary 46; its 0.51 s cooldown ends on boundary 57 (old code, firing on boundary
/// 47: 58).
#[tokio::test]
async fn sks_034_037_q_2534_cooldowns_count_from_the_fire_moment() {
    let _timed = Timed::start("sks_034_q_2534_cooldowns");
    let mut a = arena(true, "").await;
    let shot = a.late_instant(404, None).await;
    assert_eq!(shot.cooldown, Some(1.0));
    effect(&mut a.caster, shot.cast).await;
    a.tick(10).await;
    a.caster.skill_cast(request(401, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Cooldown).await;
    a.tick(1).await;
    a.caster.skill_cast(request(401, None, None)).unwrap();
    let other = start(&mut a.caster, 401).await;
    a.caster.skill_cancel().unwrap();
    interrupted(&mut a.caster, other.cast, SkillInterruptedReason::Cancelled).await;
    a.tick(9).await;
    a.caster.skill_cast(request(404, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Cooldown).await;
    a.tick(1).await;
    a.caster.skill_cast(request(404, None, None)).unwrap();
    let again = fire(&mut a.caster, 404).await;
    effect(&mut a.caster, again.cast).await;

    // The global cooldown of that fire, on boundary 21, ends on boundary 31.
    a.tick(10).await;
    let main = a.late_cast(403, None).await;
    a.tick(15).await;
    a.fire_due(LATE).await;
    let shot = fire(&mut a.caster, 403).await;
    assert_eq!((shot.cast, shot.cooldown), (main.cast, Some(0.51)));
    effect(&mut a.caster, shot.cast).await;
    a.tick(10).await;
    a.caster.skill_cast(request(403, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Cooldown).await;
    a.tick(1).await;
    a.caster.skill_cast(request(403, None, None)).unwrap();
    let next = start(&mut a.caster, 403).await;
    a.caster.skill_cancel().unwrap();
    interrupted(&mut a.caster, next.cast, SkillInterruptedReason::Cancelled).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-034, SKS-054 (Q-2534): a status a fire puts on ends on the first boundary at or after the
/// fire's own moment + its duration. The instant 0.5 s status fired 17 ms into tick 0 ends on
/// boundary 11 (old code: 10); the 0.51 s status of a cast asked 17 ms into tick 11 and fired
/// 17 ms after boundary 26 ends on boundary 37 (old code, firing on boundary 27: 38).
#[tokio::test]
async fn sks_034_q_2534_a_status_ends_counted_from_the_fire_moment() {
    let _timed = Timed::start("sks_034_q_2534_status_end");
    let mut a = arena(false, "").await;
    let npc = a.npc;
    let shot = a.late_instant(405, None).await;
    effect(&mut a.caster, shot.cast).await;
    let instance = status_update(&mut a.caster).await.set[0].instance;
    a.tick(10).await;
    zone_barrier(&mut a.caster, npc, no_status_or_cast).await;
    a.tick(1).await;
    assert_eq!(removed(&mut a.caster).await, [instance]);

    let main = a.late_cast(406, None).await;
    a.tick(15).await;
    a.fire_due(LATE).await;
    assert_eq!(fire(&mut a.caster, 406).await.cast, main.cast);
    effect(&mut a.caster, main.cast).await;
    let instance = status_update(&mut a.caster).await.set[0].instance;
    a.tick(10).await;
    zone_barrier(&mut a.caster, npc, no_status_or_cast).await;
    a.tick(1).await;
    assert_eq!(removed(&mut a.caster).await, [instance]);
    a.server.shutdown().await.unwrap();
}

/// SKS-034, SKS-054 (Q-2534): the periodic ticks of an over-time status a fire puts on count
/// from the fire's own moment. Two 0.5 s ticks fired 17 ms into tick 0 fall on boundaries 11 and
/// 21 (old code: 10 and 20); two 0.51 s ticks of a cast asked 17 ms into tick 22 and fired 17 ms
/// after boundary 37 fall on boundaries 48 and 58 (old code, firing on boundary 38: 49 and 59).
#[tokio::test]
async fn sks_034_054_q_2534_periodic_ticks_count_from_the_fire_moment() {
    let _timed = Timed::start("sks_034_q_2534_periodic");
    let mut a = arena(false, "").await;
    let npc = a.npc;
    let shot = a.late_instant(407, Some(npc)).await;
    effect(&mut a.caster, shot.cast).await;
    for gap in [11, 10] {
        a.tick(gap - 1).await;
        a.no_effect_of(shot.cast).await;
        a.tick(1).await;
        assert_eq!(effect(&mut a.caster, shot.cast).await.entries[0].hp, -5);
    }
    // The instance has ended with its last tick: the next one is put on afresh.
    a.tick(1).await;

    let main = a.late_cast(408, Some(npc)).await;
    a.tick(15).await;
    a.fire_due(LATE).await;
    assert_eq!(fire(&mut a.caster, 408).await.cast, main.cast);
    effect(&mut a.caster, main.cast).await;
    for gap in [11, 10] {
        a.tick(gap - 1).await;
        a.no_effect_of(main.cast).await;
        a.tick(1).await;
        assert_eq!(effect(&mut a.caster, main.cast).await.entries[0].hp, -5);
    }
    a.server.shutdown().await.unwrap();
}

/// SKS-034, SKS-038 (Q-2534): a cast fired between ticks lands as an instant cast does, counted
/// from its fire's own moment: the 1 s flight of a cast fired 17 ms after boundary 10 lands on
/// boundary 31 (the first at or after fire + 1 s), and `SkillFire.landing` is the 1.033 s from the
/// fire to it. Old code fired it on boundary 11 with `landing` 1 s.
#[tokio::test]
async fn sks_034_038_q_2534_a_landing_counts_from_a_fire_between_ticks() {
    let _timed = Timed::start("sks_034_q_2534_landing");
    let mut a = arena(false, "").await;
    let npc = a.npc;
    a.command(Command::MoveNpc(npc, GROUND)).await;
    let main = a.late_cast(409, Some(npc)).await;
    a.tick(10).await;
    a.fire_due(LATE).await;
    let shot = fire(&mut a.caster, 409).await;
    assert_eq!(shot.cast, main.cast);
    assert!(
        shot.landing >= 1.0 && (shot.landing - 1.033).abs() < 1e-4,
        "{}",
        shot.landing
    );
    a.tick(20).await;
    a.no_effect_of(main.cast).await;
    a.tick(1).await;
    effect(&mut a.caster, main.cast).await;
    a.server.shutdown().await.unwrap();
}
