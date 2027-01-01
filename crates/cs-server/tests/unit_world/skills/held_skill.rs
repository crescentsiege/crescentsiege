//! A skill held behind an automatic shot (specs/47 SKS-039, specs/2D SKC-035, Q-2565), on the
//! test clock of the timing arena.
//!
//! The bow's automatic skill 34 has a 0.5 s cast time and a 0.3 s `action_time`: its interval is
//! 1 s (with the 0.5 s gap), its own action 0.8 s. The `AttackStart` arrives 17 ms into tick 0, so
//! the first shot starts at 17 ms, fires at 517 ms, ends its action at 817 ms, and the next one is
//! due at 1017 ms. Every request below arrives 17 ms into its tick; the zone's runs between ticks
//! (`FireDue`) 0.3 ms before and after a moment show what starts or fires at it.

use super::*;

/// Skill 34's `action_time`, after the timing rules.
const HELD_RULES: &str = "local timing_held = rules.skill_timing
rules.skill_timing = function(caster, skill)
    local t = timing_held(caster, skill)
    if skill.id == 34 then t.action_time = 0.3 end
    return t
end
";

/// Skill 403: an instant main skill with `no_queue`.
const HELD_SKILLS: &str = "
[[row]]
id = 403
name = \"test.held_no_queue\"
aim = \"self\"
affects = \"self\"
flags = [\"no_queue\"]
";

/// The timing arena with the bow worn, `busy_through_action` and `skills.queue_classes` set to
/// `classes` (the caster's class is 1), its requests arriving 17 ms into their ticks.
async fn held_arena(classes: &str) -> Arena {
    let settings = format!("busy_through_action = true\nqueue_classes = {classes}\n");
    let shots = Shots {
        settings: &settings,
        rules: HELD_RULES,
        attack_speed: None,
        skills: HELD_SKILLS,
    };
    let mut a = timing_arena_with("cast_time = 0.5\n", shots).await;
    wield(&a, 4, 14, 96);
    item_ok(&mut a.caster, 96).await;
    a.command(Command::RequestOffset(Duration::from_millis(OFFSET_MS)))
        .await;
    a
}

/// A cast message the caster got: its skill and `seq`.
#[derive(Debug, Clone, PartialEq)]
enum Cast {
    Start(u32, Option<u16>),
    Fire(u32, Option<u16>),
    Failed(u32, SkillCode, Option<u16>),
}

/// The caster's own cast messages before a zone round trip.
async fn casts(a: &mut Arena) -> Vec<Cast> {
    let barrier = a.passive;
    let messages = drain(&mut a.caster, barrier).await;
    own_casts(a.owner, messages)
}

/// The caster's own cast messages before a round trip through its session, which answers a dead
/// character too.
async fn session_casts(a: &mut Arena) -> Vec<Cast> {
    a.caster.gm_command("unit-test-barrier").unwrap();
    let messages = timeout(WATCHDOG, async {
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
    .expect("no GM reply");
    own_casts(a.owner, messages)
}

fn own_casts(owner: EntityId, messages: Vec<ServerMessage>) -> Vec<Cast> {
    messages
        .into_iter()
        .filter_map(|message| match message {
            ServerMessage::SkillCastStart(start) if start.caster == owner => {
                Some(Cast::Start(start.skill, start.seq))
            }
            ServerMessage::SkillFire(fire) if fire.caster == owner => Some(Cast::Fire(fire.skill, fire.seq)),
            ServerMessage::SkillFailed(failed) => Some(Cast::Failed(failed.skill, failed.code, failed.seq)),
            _ => None,
        })
        .collect()
}

/// The skill casts of `skill` among `casts`.
fn of(casts: &[Cast], skill: u32) -> Vec<Cast> {
    casts
        .iter()
        .filter(|cast| match cast {
            Cast::Start(id, _) | Cast::Fire(id, _) | Cast::Failed(id, ..) => *id == skill,
        })
        .cloned()
        .collect()
}

fn cast(skill: u32, seq: u16, target: Option<EntityId>) -> SkillCast {
    SkillCast {
        seq,
        skill,
        target,
        point: None,
        power: None,
        status: None,
        familiar: None,
    }
}

const MARGIN: Duration = Duration::from_micros(300);

/// The test clock: the tick the zone stands on.
#[derive(Default)]
struct Clock {
    tick: u64,
}

impl Clock {
    /// Steps the ticks before `ms` (after boundary 0) and runs what is due by `margin` before
    /// (`after` false) or after it, between ticks; what the caster got meanwhile.
    async fn run(&mut self, a: &mut Arena, ms: u64, after: bool) -> Vec<Cast> {
        let (on, into) = (ms / TICK_MS, Duration::from_millis(ms % TICK_MS));
        assert!(on >= self.tick, "{ms} ms is behind tick {}", self.tick);
        a.tick(on - self.tick).await;
        self.tick = on;
        let into = if after { into + MARGIN } else { into - MARGIN };
        a.command(Command::FireDue(into)).await;
        casts(a).await
    }

    async fn before(&mut self, a: &mut Arena, ms: u64) -> Vec<Cast> {
        self.run(a, ms, false).await
    }

    async fn after(&mut self, a: &mut Arena, ms: u64) -> Vec<Cast> {
        self.run(a, ms, true).await
    }

    /// Steps the ticks before `ms` (17 ms into its tick) and sends `request`, arriving then; what
    /// the caster got meanwhile and as it was handled.
    async fn send(&mut self, a: &mut Arena, ms: u64, request: SkillCast) -> Vec<Cast> {
        assert_eq!(ms % TICK_MS, OFFSET_MS);
        let on = ms / TICK_MS;
        a.tick(on - self.tick).await;
        self.tick = on;
        a.caster.skill_cast(request).unwrap();
        casts(a).await
    }

    /// Steps `count` ticks; what the caster got.
    async fn ticks(&mut self, a: &mut Arena, count: u64) -> Vec<Cast> {
        a.tick(count).await;
        self.tick += count;
        casts(a).await
    }
}

/// Switches auto-attack on 17 ms into tick 0: the first shot starts at once.
async fn shoot(a: &mut Arena) {
    a.caster.attack_start(a.npc).unwrap();
    assert_eq!(casts(a).await, [Cast::Start(34, None)]);
}

/// SKS-039, SKC-035 (Q-2565): a main skill sent behind the bow's shot, during its draw (267 ms),
/// in its action after the fire (617 ms) or in the gap behind it (867 ms), is held: nothing
/// answers it, the shot due at 1017 ms does not start, and the skill (skill 400, 1 s cast time)
/// starts instead, between ticks, one interval counted with its own cast time after the shot's
/// start: 17 ms + 1 s + 0.5 s = 1517 ms, its `SkillCastStart` carrying the request's `seq` (its
/// `SkillFire` none, as for every cast that sent a `SkillCastStart`). It fires 1.2 s later; the
/// chain counts on from its start, and the next shot, due during its cast, starts on the first
/// tick after its fire. Old code answered the request during the draw `busy` at once and
/// started it at once in the action and the gap.
#[tokio::test]
async fn sks_039_q_2565_a_skill_sent_behind_a_shot_starts_instead_of_the_next_one() {
    let _timed = Timed::start("sks_039_q_2565_held");
    for (phase, sent) in [("draw", 267), ("action", 617), ("gap", 867)] {
        let mut a = held_arena("[1]").await;
        let npc = a.npc;
        shoot(&mut a).await;
        let mut clock = Clock::default();
        let mut events = Vec::new();
        if sent < 517 {
            events.extend(clock.send(&mut a, sent, cast(400, 40, Some(npc))).await);
        }
        events.extend(clock.after(&mut a, 517).await);
        if sent > 517 {
            events.extend(clock.send(&mut a, sent, cast(400, 40, Some(npc))).await);
        }
        assert_eq!(
            events,
            [Cast::Fire(34, None)],
            "{phase}: the shot fires, the skill is held"
        );
        assert!(
            clock.after(&mut a, 1017).await.is_empty(),
            "{phase}: no shot at 1017 ms"
        );
        assert!(clock.before(&mut a, 1517).await.is_empty(), "{phase}");
        assert_eq!(
            clock.after(&mut a, 1517).await,
            [Cast::Start(400, Some(40))],
            "{phase}: the held skill starts at 1517 ms"
        );
        assert!(clock.before(&mut a, 2717).await.is_empty(), "{phase}");
        assert_eq!(
            clock.after(&mut a, 2717).await,
            [Cast::Fire(400, None)],
            "{phase}"
        );
        // Due at 2517 ms, during the held skill's cast: the next shot starts on tick 55.
        assert_eq!(
            clock.ticks(&mut a, 1).await,
            [Cast::Start(34, None)],
            "{phase}: the next shot on tick 55"
        );
        a.server.shutdown().await.unwrap();
    }
}

/// SKS-039 (Q-2565): one skill is held at a time: a second one takes the first's place, and the
/// first is answered `busy` with its `seq` at once. The second, instant skill 31, has an interval of
/// only the 0.5 s gap, but never starts before the shot's action has ended: at 817 ms, not
/// 517 ms; being instant, its `SkillFire` carries its `seq`. The chain counts on from that start:
/// the next shot starts at 1817 ms, none at 1017 ms. Old code answered both requests `busy` as
/// they came, during the draw.
#[tokio::test]
async fn sks_039_q_2565_a_second_skill_replaces_the_held_one_and_waits_for_the_shot_s_action() {
    let _timed = Timed::start("sks_039_q_2565_replaced");
    let mut a = held_arena("[1]").await;
    let npc = a.npc;
    shoot(&mut a).await;
    let mut clock = Clock::default();
    assert!(clock.send(&mut a, 267, cast(400, 41, Some(npc))).await.is_empty());
    assert_eq!(
        clock.send(&mut a, 417, cast(31, 42, None)).await,
        [Cast::Failed(400, SkillCode::Busy, Some(41))]
    );
    assert_eq!(clock.after(&mut a, 517).await, [Cast::Fire(34, None)]);
    assert!(clock.before(&mut a, 817).await.is_empty());
    assert_eq!(clock.after(&mut a, 817).await, [Cast::Fire(31, Some(42))]);
    assert!(clock.after(&mut a, 1017).await.is_empty(), "no shot at 1017 ms");
    assert!(clock.before(&mut a, 1817).await.is_empty());
    assert_eq!(clock.after(&mut a, 1817).await, [Cast::Start(34, None)]);
    a.server.shutdown().await.unwrap();
}

/// SKS-039 (Q-2565): every check of SKS-031 runs when the held skill starts; one that fails there
/// answers with its code and the request's `seq`, auto-attack stays on and the chain counts on
/// from that start. Skill 13 (instant, 51 mp of the caster's 50) starts at 817 ms (the shot's
/// action) and is refused `no_mp`; the next shot starts at 1817 ms. Skill 1 (2 s cast time, range
/// 0.5 m), with the monster 4.5 m away (in the bow's range), starts at 17 ms + 2.5 s = 2517 ms,
/// no shot before it, and is refused `too_far`; the next shot starts at 3517 ms. Old code answered
/// both requests `busy` during the draw.
#[tokio::test]
async fn sks_039_q_2565_a_held_skill_s_checks_run_at_its_start() {
    let _timed = Timed::start("sks_039_q_2565_checks");
    let mut a = held_arena("[1]").await;
    shoot(&mut a).await;
    let mut clock = Clock::default();
    assert!(clock.send(&mut a, 267, cast(13, 43, None)).await.is_empty());
    assert_eq!(clock.after(&mut a, 517).await, [Cast::Fire(34, None)]);
    assert!(clock.before(&mut a, 817).await.is_empty());
    assert_eq!(
        clock.after(&mut a, 817).await,
        [Cast::Failed(13, SkillCode::NoMp, Some(43))]
    );
    assert!(clock.before(&mut a, 1817).await.is_empty());
    assert_eq!(clock.after(&mut a, 1817).await, [Cast::Start(34, None)]);
    a.server.shutdown().await.unwrap();

    let mut a = held_arena("[1]").await;
    a.command(Command::MoveNpc(a.npc, [10.5, 0.0, 4.0])).await;
    let npc = a.npc;
    shoot(&mut a).await;
    let mut clock = Clock::default();
    assert!(clock.send(&mut a, 267, cast(1, 44, Some(npc))).await.is_empty());
    assert_eq!(clock.after(&mut a, 517).await, [Cast::Fire(34, None)]);
    assert!(clock.before(&mut a, 2517).await.is_empty(), "no shot before it");
    assert_eq!(
        clock.after(&mut a, 2517).await,
        [Cast::Failed(1, SkillCode::TooFar, Some(44))]
    );
    assert!(clock.before(&mut a, 3517).await.is_empty());
    assert_eq!(clock.after(&mut a, 3517).await, [Cast::Start(34, None)]);
    a.server.shutdown().await.unwrap();
}

/// SKS-039 (Q-2565): an `AttackStop`, an `AttackStart`, the end of auto-attack (its target
/// killed), the player's death and a worn change after which no `skills.auto_attack` row matches
/// drop the held skill: it is answered `busy` with its `seq` and never starts. Old code answered
/// the request `busy` at once, during the draw.
#[tokio::test]
async fn sks_039_q_2565_a_held_skill_is_dropped_with_auto_attack_death_or_the_row() {
    let _timed = Timed::start("sks_039_q_2565_dropped");
    for cause in [
        "attack_stop",
        "attack_start",
        "target_killed",
        "death",
        "worn_change",
    ] {
        let mut a = held_arena("[1]").await;
        let (npc, owner) = (a.npc, a.owner);
        shoot(&mut a).await;
        let mut clock = Clock::default();
        assert!(
            clock.send(&mut a, 267, cast(400, 45, Some(npc))).await.is_empty(),
            "{cause}"
        );
        clock.ticks(&mut a, 3).await;
        match cause {
            "attack_stop" => a.caster.attack_stop().unwrap(),
            "attack_start" => a.caster.attack_start(npc).unwrap(),
            "target_killed" => {
                a.command(Command::Kill(npc)).await;
            }
            "death" => {
                a.command(Command::Kill(owner)).await;
            }
            // The 0.5 s weapon of kind 78 to the right hand: no row matches it.
            _ => wield(&a, 3, 13, 97),
        }
        // A dead caster's combat requests go unanswered: its session answers instead.
        let dead = cause == "death";
        let mut events = if dead {
            session_casts(&mut a).await
        } else {
            casts(&mut a).await
        };
        a.tick(42).await;
        events.extend(if dead {
            session_casts(&mut a).await
        } else {
            casts(&mut a).await
        });
        assert_eq!(
            of(&events, 400),
            [Cast::Failed(400, SkillCode::Busy, Some(45))],
            "{cause}: {events:?}"
        );
        a.server.shutdown().await.unwrap();
    }
}

/// SKS-039 (Q-2565): only a holdable skill is held. During the shot's draw, a class outside
/// `skills.queue_classes`, a `no_queue` skill (403), the skill being cast (the automatic skill 34)
/// and one cooling down (skill 3, cast just before the `AttackStart`, 1 s cooldown) are answered
/// `busy` at once, as before; skill 400 is held (nothing answers it). Outside the queue classes a
/// skill sent in the gap starts at once, as before. Old code gave the same refusals and starts,
/// and answered the holdable skill `busy` too.
#[tokio::test]
async fn sks_039_q_2565_only_a_holdable_skill_is_held() {
    let _timed = Timed::start("sks_039_q_2565_not_held");
    let mut a = held_arena("[2]").await;
    let npc = a.npc;
    shoot(&mut a).await;
    let mut clock = Clock::default();
    assert_eq!(
        clock.send(&mut a, 267, cast(400, 50, Some(npc))).await,
        [Cast::Failed(400, SkillCode::Busy, Some(50))],
        "a class outside the queue classes"
    );
    assert_eq!(clock.after(&mut a, 517).await, [Cast::Fire(34, None)]);
    assert_eq!(
        clock.send(&mut a, 867, cast(400, 51, Some(npc))).await,
        [Cast::Start(400, Some(51))],
        "in the gap it starts as before"
    );
    a.server.shutdown().await.unwrap();

    let mut a = held_arena("[1]").await;
    let npc = a.npc;
    a.caster.skill_cast(cast(3, 52, None)).unwrap();
    assert_eq!(casts(&mut a).await, [Cast::Fire(3, Some(52))]);
    shoot(&mut a).await;
    let mut clock = Clock::default();
    for (ms, skill, target) in [(117, 403, None), (167, 34, Some(npc)), (217, 3, None)] {
        let seq = 53 + skill as u16;
        assert_eq!(
            clock.send(&mut a, ms, cast(skill, seq, target)).await,
            [Cast::Failed(skill, SkillCode::Busy, Some(seq))],
            "skill {skill}"
        );
    }
    assert!(
        clock.send(&mut a, 267, cast(400, 54, Some(npc))).await.is_empty(),
        "skill 400 is held"
    );
    a.server.shutdown().await.unwrap();
}

/// SKS-039 (Q-2565): a skill is held only while the last shot casts or its action or the interval
/// behind it runs. The shot from 17 ms fires at 517 ms; the monster then stands 30 m away, out of
/// reach, so the shot due at 1017 ms waits; instant skill 31 sent at 1567 ms, past that interval
/// and the action (817 ms), finds no shot and fires at once with its `seq`.
#[tokio::test]
async fn sks_039_q_2565_a_skill_sent_after_the_shot_s_interval_is_not_held() {
    let _timed = Timed::start("sks_039_q_2565_after_interval");
    let mut a = held_arena("[1]").await;
    let npc = a.npc;
    shoot(&mut a).await;
    let mut clock = Clock::default();
    assert_eq!(clock.after(&mut a, 517).await, [Cast::Fire(34, None)]);
    a.command(Command::MoveNpc(npc, [30.0, 0.0, 4.0])).await;
    assert!(clock.after(&mut a, 1017).await.is_empty(), "out of reach");
    assert_eq!(
        clock.send(&mut a, 1567, cast(31, 60, None)).await,
        [Cast::Fire(31, Some(60))]
    );
    a.server.shutdown().await.unwrap();
}

/// SKS-039 (Q-2565): a held skill never starts while the shot it waits behind still casts. Under
/// a 150 % attack speed status the instant skill 31's own interval is 0.5 / 1.5 s: sent at 267 ms
/// during the shot's draw (from 17 ms, its fire at 517 ms) it would be due at 350 ms, but it waits
/// for the shot's action and fires at 817 ms with its `seq`; nothing happens at 367 ms.
#[tokio::test]
async fn sks_039_q_2565_a_held_skill_waits_for_a_casting_shot_s_action() {
    let _timed = Timed::start("sks_039_q_2565_casting");
    let settings = "busy_through_action = true\nqueue_classes = [1]\n";
    let shots = Shots {
        settings,
        rules: HELD_RULES,
        attack_speed: Some(150),
        skills: HELD_SKILLS,
    };
    let mut a = timing_arena_with("cast_time = 0.5\n", shots).await;
    wield(&a, 4, 14, 96);
    item_ok(&mut a.caster, 96).await;
    let owner = a.owner;
    own_status(&mut a.caster, 104, owner).await;
    a.command(Command::RequestOffset(Duration::from_millis(OFFSET_MS)))
        .await;
    shoot(&mut a).await;
    let mut clock = Clock::default();
    assert!(
        clock.send(&mut a, 267, cast(31, 70, None)).await.is_empty(),
        "held"
    );
    assert!(clock.after(&mut a, 367).await.is_empty(), "the shot still casts");
    assert_eq!(clock.after(&mut a, 517).await, [Cast::Fire(34, None)]);
    assert!(clock.before(&mut a, 817).await.is_empty());
    assert_eq!(clock.after(&mut a, 817).await, [Cast::Fire(31, Some(70))]);
    a.server.shutdown().await.unwrap();
}

/// SKS-039, SKS-050 (Q-2565, Q-2570): a ground skill held behind the shot keeps the point it was
/// accepted with: sent at (9.7, 0, 5.6) during the draw (267 ms), instant skill 404 fires when the
/// shot's action ends (817 ms) at (9, 0, 5) under `skills.whole_point`, and at the sent point by
/// default. Old code fired it at the sent point with the key on too.
#[tokio::test]
async fn sks_050_q_2570_a_held_ground_skill_fires_at_the_whole_point() {
    let _timed = Timed::start("sks_050_q_2570_held");
    let skills = format!(
        "{HELD_SKILLS}\n[[row]]\nid = 404\nname = \"test.held_ground\"\naim = \"ground\"\n\
         affects = \"enemies\"\nrange_mode = \"unlimited\"\n"
    );
    for whole in [false, true] {
        let settings = format!("busy_through_action = true\nqueue_classes = [1]\nwhole_point = {whole}\n");
        let shots = Shots {
            settings: &settings,
            rules: HELD_RULES,
            attack_speed: None,
            skills: &skills,
        };
        let mut a = timing_arena_with("cast_time = 0.5\n", shots).await;
        wield(&a, 4, 14, 96);
        item_ok(&mut a.caster, 96).await;
        a.command(Command::RequestOffset(Duration::from_millis(OFFSET_MS)))
            .await;
        shoot(&mut a).await;
        let mut clock = Clock::default();
        let sent = [9.7, 0.0, 5.6];
        let request = SkillCast {
            point: Some(sent),
            ..cast(404, 60, None)
        };
        assert!(clock.send(&mut a, 267, request).await.is_empty(), "held");
        assert_eq!(clock.after(&mut a, 517).await, [Cast::Fire(34, None)]);
        assert!(clock.before(&mut a, 817).await.is_empty());
        a.command(Command::FireDue(Duration::from_millis(817 % TICK_MS) + MARGIN))
            .await;
        let barrier = a.passive;
        let fired: Vec<_> = drain(&mut a.caster, barrier)
            .await
            .into_iter()
            .filter_map(|message| match message {
                ServerMessage::SkillFire(fire) if fire.skill == 404 => Some((fire.seq, fire.point)),
                _ => None,
            })
            .collect();
        let used = if whole { [9.0, 0.0, 5.0] } else { sent };
        assert_eq!(fired, [(Some(60), Some(used))], "whole {whole}");
        a.server.shutdown().await.unwrap();
    }
}

/// SKS-039 (Q-2565): the held skill's own interval is divided by the `attack_speed` modifier, as
/// the shot's is. Under a 150 % attack speed status skill 400 (1 s cast time), sent during the
/// shot's draw, starts (1 + 0.5) / 1.5 = 1 s after the shot's start, at 1017 ms, past the shot's
/// action (817 ms, where the next shot, at 0.667 s held to that action, would have been due).
#[tokio::test]
async fn sks_039_q_2565_a_held_skill_s_interval_counts_the_attack_speed() {
    let _timed = Timed::start("sks_039_q_2565_held_speed");
    let settings = "busy_through_action = true\nqueue_classes = [1]\n";
    let shots = Shots {
        settings,
        rules: HELD_RULES,
        attack_speed: Some(150),
        skills: HELD_SKILLS,
    };
    let mut a = timing_arena_with("cast_time = 0.5\n", shots).await;
    wield(&a, 4, 14, 96);
    item_ok(&mut a.caster, 96).await;
    let owner = a.owner;
    own_status(&mut a.caster, 104, owner).await;
    a.command(Command::RequestOffset(Duration::from_millis(OFFSET_MS)))
        .await;
    let npc = a.npc;
    shoot(&mut a).await;
    let mut clock = Clock::default();
    assert!(
        clock.send(&mut a, 267, cast(400, 71, Some(npc))).await.is_empty(),
        "held"
    );
    assert_eq!(clock.after(&mut a, 517).await, [Cast::Fire(34, None)]);
    assert!(
        clock.after(&mut a, 817).await.is_empty(),
        "nothing when the shot's action ends"
    );
    assert!(clock.before(&mut a, 1017).await.is_empty());
    assert_eq!(clock.after(&mut a, 1017).await, [Cast::Start(400, Some(71))]);
    a.server.shutdown().await.unwrap();
}

/// SKS-039 (Q-2565): a skill sent while the caster's own main cast is casting is not held, though
/// the interval behind the last shot still runs: it is answered `busy` at once, as before. In the
/// gap behind the shot (fired at 517 ms, the next one due at 1017 ms) the `no_queue` skill 405
/// (1 s cast time) starts at once at 867 ms; skill 400 sent at 917 ms, during that cast, is
/// refused `busy`.
#[tokio::test]
async fn sks_039_q_2565_a_skill_sent_during_the_own_cast_is_not_held() {
    let _timed = Timed::start("sks_039_q_2565_own_cast");
    let skills = format!(
        "{HELD_SKILLS}\n[[row]]\nid = 405\nname = \"test.held_no_queue_cast\"\naim = \"self\"\n\
         affects = \"self\"\ncast_time = 1\nflags = [\"no_queue\"]\n"
    );
    let shots = Shots {
        settings: "busy_through_action = true\nqueue_classes = [1]\n",
        rules: HELD_RULES,
        attack_speed: None,
        skills: &skills,
    };
    let mut a = timing_arena_with("cast_time = 0.5\n", shots).await;
    wield(&a, 4, 14, 96);
    item_ok(&mut a.caster, 96).await;
    a.command(Command::RequestOffset(Duration::from_millis(OFFSET_MS)))
        .await;
    let npc = a.npc;
    shoot(&mut a).await;
    let mut clock = Clock::default();
    assert_eq!(clock.after(&mut a, 517).await, [Cast::Fire(34, None)]);
    assert_eq!(
        clock.send(&mut a, 867, cast(405, 72, None)).await,
        [Cast::Start(405, Some(72))],
        "a no_queue skill starts as before"
    );
    assert_eq!(
        clock.send(&mut a, 917, cast(400, 73, Some(npc))).await,
        [Cast::Failed(400, SkillCode::Busy, Some(73))],
        "not held during the own cast"
    );
    a.server.shutdown().await.unwrap();
}
