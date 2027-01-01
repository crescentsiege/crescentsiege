//! A player's cast fires at the moment it is due, between ticks, and what a fire times counts from
//! the fire's own moment (SKS-034, Q-2534). The zone's between-ticks fire runs here through
//! `CombatTestCommand::FireDue`, the test clock's stand-in for its timer: manual ticks have no wall
//! clock, so without it their casts fire on the boundary as before. The tests at the end run the
//! zone's own timers on Tokio's paused clock, stepped as a played sequence's runner steps it
//! (SKS-034, Q-2553).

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
    arena_on(global, rules, false).await
}

/// As [`arena`]; `clocked`: the zone's own timers run on Tokio's clock (no manual ticks).
async fn arena_on(global: bool, rules: &str, clocked: bool) -> Arena {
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
        clocked,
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

/// SKS-034 (Q-2534): only a player's main cast fires between ticks. The background skill 2
/// (0.5 s), requested 17 ms into tick 0, fires on boundary 11, the first at or after 517 ms: a
/// run between ticks 18 ms into tick 10 fires nothing.
#[tokio::test]
async fn sks_034_q_2534_a_background_cast_fires_on_the_boundary() {
    let _timed = Timed::start("sks_034_q_2534_background");
    let mut a = arena(false, "").await;
    let background = a.late_cast(2, None).await;
    a.tick(10).await;
    a.quiet_cast().await;
    a.fire_due(LATE + Duration::from_millis(1)).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(fire(&mut a.caster, 2).await.cast, background.cast);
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

/// The tick period of these tests.
const PERIOD: Duration = Duration::from_millis(50);

/// The moment a boundary of the zone's ticks was due, on the zone clock: stepped until the zone
/// has run a tick, so it is one of the timer's.
async fn zone_clock(a: &Arena) -> tokio::time::Instant {
    for _ in 0..200 {
        let Reply::ZoneClock { tick, boundary } = a.command(Command::ZoneClock).await else {
            unreachable!()
        };
        if tick > 0 {
            return boundary;
        }
        step_to(tokio::time::Instant::now() + Duration::from_millis(1)).await;
    }
    panic!("no tick within 200 ms");
}

/// Lets the zone take what reached it at the clock's time, as the runner's settle does.
async fn settle() {
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
}

/// Runs the held clock to `target` a millisecond (Tokio's timer step) at a time, settling after
/// each, as a played sequence's runner runs its server to a step's time.
async fn step_to(target: tokio::time::Instant) {
    loop {
        let now = tokio::time::Instant::now();
        if now >= target {
            return;
        }
        tokio::time::advance((target - now).min(Duration::from_millis(1))).await;
        settle().await;
    }
}

/// Runs the held clock to `target` in one step, as a runner's step past a due moment does.
async fn jump_to(target: tokio::time::Instant) {
    let now = tokio::time::Instant::now();
    tokio::time::advance(target.saturating_duration_since(now)).await;
}

/// The next millisecond of Tokio's timer wheel, on which a timer wakes: found by stepping the
/// held clock a microsecond at a time until a 1 ns sleep, whose deadline the wheel rounds up to
/// that millisecond, has woken.
async fn timer_millisecond() -> tokio::time::Instant {
    use std::future::Future;
    let probe = tokio::time::sleep(Duration::from_nanos(1));
    tokio::pin!(probe);
    for _ in 0..2_000 {
        let woken =
            std::future::poll_fn(|cx| std::task::Poll::Ready(probe.as_mut().poll(cx).is_ready())).await;
        if woken {
            return tokio::time::Instant::now();
        }
        tokio::time::advance(Duration::from_micros(1)).await;
    }
    panic!("no timer millisecond within 2 ms");
}

/// Messages up to the reply to a `TargetHp` request on `barrier`: whether the `SkillFire` of
/// `cast` came first, and its `landing`.
async fn fire_before_reply(bot: &mut Bot, barrier: EntityId, cast: u32) -> Option<f32> {
    bot.target_hp(barrier).unwrap();
    let mut landing = None;
    loop {
        let message = bot.recv_without_social_notices().await.unwrap();
        match message {
            ServerMessage::TargetHp(reply) if reply.id == barrier => return landing,
            ServerMessage::SkillFire(shot) if shot.cast == cast => landing = Some(shot.landing),
            ServerMessage::SkillInterrupted(stop) if stop.cast == cast => panic!("{stop:?}"),
            _ => {}
        }
    }
}

/// The 1 s flight of skill 409 fired at `moment` lands on the first boundary at or after
/// `moment` + 1 s; `SkillFire.landing` is the time from the fire to it.
fn landing_from(moment: tokio::time::Instant, boundary: tokio::time::Instant) -> f32 {
    let lands = moment + Duration::from_secs(1);
    let periods = lands
        .saturating_duration_since(boundary)
        .as_nanos()
        .div_ceil(PERIOD.as_nanos());
    let on = boundary + PERIOD * u32::try_from(periods).unwrap();
    (on - moment).as_secs_f32()
}

/// SKS-034 (Q-2553): on a virtual clock (the zone's own timers on Tokio's paused clock, no manual
/// ticks) a cast fires between ticks at its due moment, not when the zone wakes: the clock jumps
/// from 2 ms before the due moment to a step 6 ms after it, in the same tick period, and the
/// fire's `SkillFire.landing` is counted from the due moment (1.033 s for a fire 17 ms after its
/// boundary), before the step's own request is answered. Jumping past the next boundary too
/// (from 2 ms before to 8 ms after), the cast due 3 ms before that boundary fires at its moment
/// before that tick runs (landing 1.003 s), not in the tick; and one due 3 ms after a boundary
/// the clock jumps across (from 5 ms before the due moment to 5 ms after) fires at its moment
/// right after that tick (landing 1.047 s). Old code took the zone's wake as the moment (landing
/// 1.027 s and 1.042 s), and in the second case fired it in the tick, on the boundary (1.000 s).
#[tokio::test]
async fn sks_034_q_2553_a_virtual_clock_fires_at_the_due_moment_when_it_jumps_past_it() {
    let _timed = Timed::start("sks_034_q_2553_jump");
    let mut a = arena_on(false, "", true).await;
    let npc = a.npc;
    a.command(Command::MoveNpc(npc, GROUND)).await;
    let passive = a.passive;
    crate::held_clock::paused(WATCHDOG, async {
        for (into, before, past) in [(17, 2, 6), (47, 2, 8), (3, 5, 5)] {
            let boundary = zone_clock(&a).await;
            let asked = boundary + PERIOD * 2 + Duration::from_millis(into);
            step_to(asked).await;
            a.caster.skill_cast(request(409, Some(npc), None)).unwrap();
            let main = start(&mut a.caster, 409).await;
            let due = asked + Duration::from_millis(500);
            step_to(due - Duration::from_millis(before)).await;
            jump_to(due + Duration::from_millis(past)).await;
            let landing = fire_before_reply(&mut a.caster, passive, main.cast)
                .await
                .expect("the fire before the later step's request");
            let expected = landing_from(due, boundary);
            assert!((landing - expected).abs() < 1e-4, "{landing} {expected}");
            effect_after(&mut a, main.cast).await;
        }
    })
    .await;
    a.server.shutdown().await.unwrap();
}

/// SKS-034 (Q-2553): a step before the timer's millisecond. Tokio wakes the fire's timer on the
/// first millisecond of its wheel at or after the due moment; a runner's step (a frame's time,
/// not a whole millisecond) can fall between the two. The cast due 0.5 ms after such a
/// millisecond fires, at its due moment, before the request of a step 0.2 ms after it, though
/// its timer has not woken yet. Old code answered the request first and fired at the next
/// millisecond.
#[tokio::test]
async fn sks_034_q_2553_a_step_before_the_timer_s_millisecond_comes_after_the_fire() {
    let _timed = Timed::start("sks_034_q_2553_sub_ms");
    let mut a = arena_on(false, "", true).await;
    let npc = a.npc;
    a.command(Command::MoveNpc(npc, GROUND)).await;
    let passive = a.passive;
    crate::held_clock::paused(WATCHDOG, async {
        let boundary = zone_clock(&a).await;
        let millisecond = timer_millisecond().await;
        // The request on a whole millisecond of the wheel and a half, its due moment 2 to 48 ms
        // into a tick period, clear of the boundaries.
        let mut asked = millisecond + Duration::from_micros(500) + PERIOD * 2;
        loop {
            let phase = (asked + Duration::from_millis(500))
                .duration_since(boundary)
                .as_nanos()
                % PERIOD.as_nanos();
            if (2_000_000..48_000_000).contains(&phase) {
                break;
            }
            asked += Duration::from_millis(1);
        }
        step_to(asked).await;
        a.caster.skill_cast(request(409, Some(npc), None)).unwrap();
        let main = start(&mut a.caster, 409).await;
        let due = asked + Duration::from_millis(500);
        step_to(due + Duration::from_micros(200)).await;
        let landing = fire_before_reply(&mut a.caster, passive, main.cast)
            .await
            .expect("the fire before the step's request");
        let expected = landing_from(due, boundary);
        assert!((landing - expected).abs() < 1e-4, "{landing} {expected}");
        effect_after(&mut a, main.cast).await;
    })
    .await;
    a.server.shutdown().await.unwrap();
}

/// SKS-034 (Q-2534, Q-2553): on a virtual clock too, a zone busy at the due moment fires right
/// after: the zone blocked from 5 ms before the due moment to 15 ms after it fires when it is
/// free (a landing of 1.016 s to 1.018 s, not the due moment's 1.033 s), before its next tick.
/// Unchanged from old code, which also fired at the zone's wake.
#[tokio::test]
async fn sks_034_q_2553_a_busy_zone_on_a_virtual_clock_fires_right_after() {
    let _timed = Timed::start("sks_034_q_2553_busy");
    let mut a = arena_on(false, "", true).await;
    let npc = a.npc;
    a.command(Command::MoveNpc(npc, GROUND)).await;
    let passive = a.passive;
    crate::held_clock::paused(WATCHDOG, async {
        let boundary = zone_clock(&a).await;
        let asked = boundary + PERIOD * 2 + Duration::from_millis(17);
        step_to(asked).await;
        a.caster.skill_cast(request(409, Some(npc), None)).unwrap();
        let main = start(&mut a.caster, 409).await;
        let due = asked + Duration::from_millis(500);
        step_to(due - Duration::from_millis(5)).await;
        let (blocked, ()) = tokio::join!(a.command(Command::Block(Duration::from_millis(20))), async {
            settle().await;
            step_to(due + Duration::from_millis(20)).await;
        });
        assert!(matches!(blocked, Reply::Applied), "{blocked:?}");
        let landing = fire_before_reply(&mut a.caster, passive, main.cast)
            .await
            .expect("the fire once the zone is free");
        assert!((1.0155..1.0185).contains(&landing), "{landing}");
        effect_after(&mut a, main.cast).await;
    })
    .await;
    a.server.shutdown().await.unwrap();
}

/// Steps the held clock until the 1 s flight of `cast` has landed, and takes its `SkillEffect`.
async fn effect_after(a: &mut Arena, cast: u32) {
    let until = tokio::time::Instant::now() + Duration::from_millis(1_100);
    step_to(until).await;
    effect(&mut a.caster, cast).await;
}

/// The clocked cast arena (as [`arena_on`]) with `row` added to the automatic skill 34, `settings`
/// added to the skill settings, the monster 1 m from the caster and the bow (kind 77, whose
/// `skills.auto_attack` row casts skill 34) in the right hand.
async fn clocked_bow(row: &str, settings: &str) -> Arena {
    let skills = format!(
        "{}\n{}\n{SKILLS}",
        include_str!("../../zone/skills_cast.toml")
            .replace("name = \"test.auto\"\n", &format!("name = \"test.auto\"\n{row}")),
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
        settings,
        files: &files,
        clocked: true,
        ..ArenaExtras::default()
    };
    let mut a = Arena::configured(1, false, false, false, None, extras).await;
    a.command(Command::MoveNpc(a.npc, [7.0, 0.0, 4.0])).await;
    a.caster
        .move_item(cs_bot::proto::ItemMove {
            seq: 80,
            from: Pos { area: 1, index: 4 },
            to: Pos { area: 0, index: 0 },
            serial: 14,
            count: 0,
        })
        .unwrap();
    item_ok(&mut a.caster, 80).await;
    a
}

/// The caster's messages up to the reply to a `TargetHp` request on `barrier`.
async fn before_reply(bot: &mut Bot, barrier: EntityId) -> Vec<ServerMessage> {
    bot.target_hp(barrier).unwrap();
    let mut seen = Vec::new();
    loop {
        let message = bot.recv_without_social_notices().await.unwrap();
        if matches!(&message, ServerMessage::TargetHp(reply) if reply.id == barrier) {
            return seen;
        }
        seen.push(message);
    }
}

/// SKS-039 (Q-2553): a step before the timer's millisecond, for an automatic cast. The bow's
/// instant skill 34 runs at the 0.5 s gap: the `AttackStart` on a whole millisecond of the wheel
/// and a half fires the first shot at once, and the next one, due 0.5 ms after a millisecond,
/// fires at its due moment before the request of a step 0.2 ms after it, though its timer has not
/// woken yet, as a cast due there does (above).
#[tokio::test]
async fn sks_039_q_2553_a_step_before_the_timer_s_millisecond_comes_after_the_shot() {
    let _timed = Timed::start("sks_039_q_2553_sub_ms_shot");
    let mut a = clocked_bow("", "").await;
    let (npc, passive) = (a.npc, a.passive);
    crate::held_clock::paused(WATCHDOG, async {
        let boundary = zone_clock(&a).await;
        let millisecond = timer_millisecond().await;
        // The `AttackStart` on a whole millisecond of the wheel and a half, the next shot due 2 to
        // 48 ms into a tick period, clear of the boundaries.
        let mut asked = millisecond + Duration::from_micros(500) + PERIOD * 2;
        loop {
            let phase = (asked + Duration::from_millis(500))
                .duration_since(boundary)
                .as_nanos()
                % PERIOD.as_nanos();
            if (2_000_000..48_000_000).contains(&phase) {
                break;
            }
            asked += Duration::from_millis(1);
        }
        step_to(asked).await;
        a.caster.attack_start(npc).unwrap();
        fire(&mut a.caster, 34).await;
        step_to(asked + Duration::from_millis(500) + Duration::from_micros(200)).await;
        let seen = before_reply(&mut a.caster, passive).await;
        assert!(
            seen.iter()
                .any(|message| matches!(message, ServerMessage::SkillFire(fire) if fire.skill == 34)),
            "the shot before the step's request: {seen:?}"
        );
    })
    .await;
    a.server.shutdown().await.unwrap();
}

/// SKS-034, SKS-039 (Q-2553, Q-2565): what a run between ticks right after a tick sets for the
/// end of a request goes out then, before the next request is answered. The bow's skill 34 with
/// a 0.5 s cast time is due to fire 3 ms after a boundary the clock jumps across (from 5 ms before
/// the fire to 5 ms after), so it fires at its moment right after that tick; the monster moved
/// 9.5 m away meanwhile, it is refused `too_far`, which ends auto-attack and drops instant skill
/// 31, held behind the shot: its `busy` comes before the reply to the step's request.
#[tokio::test]
async fn sks_039_q_2565_a_held_skill_dropped_right_after_a_tick_is_answered_then() {
    let _timed = Timed::start("sks_039_q_2565_after_tick");
    let mut a = clocked_bow("cast_time = 0.5\n", "queue_classes = [1]\n").await;
    let (npc, passive) = (a.npc, a.passive);
    crate::held_clock::paused(WATCHDOG, async {
        let boundary = zone_clock(&a).await;
        let asked = boundary + PERIOD * 2 + Duration::from_millis(3);
        step_to(asked).await;
        a.caster.attack_start(npc).unwrap();
        start(&mut a.caster, 34).await;
        step_to(asked + Duration::from_millis(100)).await;
        a.caster.skill_cast(request(31, None, None)).unwrap();
        a.command(Command::MoveNpc(npc, [15.5, 0.0, 4.0])).await;
        let held = before_reply(&mut a.caster, passive).await;
        assert!(
            !held
                .iter()
                .any(|message| matches!(message, ServerMessage::SkillFailed(_))),
            "skill 31 is held: {held:?}"
        );
        let due = asked + Duration::from_millis(500);
        step_to(due - Duration::from_millis(5)).await;
        jump_to(due + Duration::from_millis(5)).await;
        let seen = before_reply(&mut a.caster, passive).await;
        let refused = |skill: u32, code: SkillCode| {
            seen.iter().any(|message| {
                matches!(message, ServerMessage::SkillFailed(failed)
                    if failed.skill == skill && failed.code == code)
            })
        };
        assert!(refused(34, SkillCode::TooFar), "{seen:?}");
        assert!(refused(31, SkillCode::Busy), "{seen:?}");
    })
    .await;
    a.server.shutdown().await.unwrap();
}
