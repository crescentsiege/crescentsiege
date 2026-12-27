#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use cs_proto::{
    AttackOutcome, AttackResult, Death, ItemDetail, ItemResult, SelfStats, SkillCastStart, SkillFailed,
    SkillFire, SkillInterrupted,
};

use super::*;

const ME: EntityId = 7;
const NPC: EntityId = 40;

fn setup(one_way: u64, jitter: u64) -> Setup {
    Setup {
        me: ME,
        start: [6.0, 0.0, 4.0],
        target_templates: vec![1],
        targets: vec![NPC],
        skills: vec![
            SkillSpec {
                id: 201,
                cast_time: Duration::ZERO,
                cooldown: Duration::from_secs(1),
                group: 0,
                mp_cost: 3,
                cancel_on_move: true,
                weapons: Vec::new(),
                aimed: true,
            },
            SkillSpec {
                id: 203,
                cast_time: Duration::from_secs(1),
                cooldown: Duration::from_secs(2),
                group: 0,
                mp_cost: 5,
                cancel_on_move: true,
                weapons: vec![77],
                aimed: true,
            },
        ],
        attack_interval: Duration::from_secs(1),
        weapons: [
            Weapon {
                serial: 11,
                kind: 77,
                bag: Pos { area: 1, index: 0 },
            },
            Weapon {
                serial: 12,
                kind: 78,
                bag: Pos { area: 1, index: 1 },
            },
        ],
        hand: Pos { area: 0, index: 0 },
        mp: 40,
        area: [[5.0, 7.0], [3.0, 5.0]],
        speeds: [1.5, 4.5, 1.5],
        stun: Duration::from_secs(1),
        link: Link {
            one_way: Duration::from_millis(one_way),
            jitter: Duration::from_millis(jitter),
        },
        tick: Duration::from_millis(50),
    }
}

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

fn end(at: u64, mp: u32) -> EndState {
    EndState {
        at: ms(at),
        mp,
        state: 0,
        cooldowns: Vec::new(),
        selected: Some(NPC),
        attacking: false,
    }
}

fn strike(player: &mut Player, at: u64) {
    player.saw(
        &ServerMessage::AttackResult(AttackResult {
            attacker: ME,
            target: NPC,
            result: AttackOutcome::Hit,
            damage: 1,
            target_hp_pct: 90,
            kind: None,
        }),
        ms(at),
    );
}

fn fire(player: &mut Player, at: u64, cast: u32, skill: u32, seq: Option<u16>, cooldown: f32) {
    player.saw(
        &ServerMessage::SkillFire(SkillFire {
            caster: ME,
            cast,
            skill,
            target: Some(NPC),
            point: None,
            item: None,
            landing: 0.0,
            seq,
            cooldown: Some(cooldown),
        }),
        ms(at),
    );
}

fn stats(player: &mut Player, at: u64, mp: u32) {
    player.saw(
        &ServerMessage::SelfStats(SelfStats {
            hp: 100,
            hp_max: 100,
            mp,
            mp_max: 40,
            stats: Vec::new(),
            experience: 0,
            hp_source: None,
            attack_interval: None,
            attack_reach: None,
            attack_centre_limit: None,
        }),
        ms(at),
    );
}

fn start(player: &mut Player, at: u64, cast: u32, skill: u32, seq: u16) {
    player.saw(
        &ServerMessage::SkillCastStart(SkillCastStart {
            caster: ME,
            cast,
            skill,
            target: Some(NPC),
            point: None,
            cast_time: 1.0,
            seq: Some(seq),
        }),
        ms(at),
    );
}

fn failed(player: &mut Player, at: u64, seq: u16, skill: u32, code: SkillCode) {
    player.saw(
        &ServerMessage::SkillFailed(SkillFailed {
            seq: Some(seq),
            cast: None,
            skill,
            code,
            detail: None,
            caster: None,
        }),
        ms(at),
    );
}

fn checks(player: &Player, end: &EndState) -> Vec<Check> {
    check(player.setup(), player.log(), end)
        .into_iter()
        .map(|finding| finding.check)
        .collect()
}

#[test]
fn tst_053_the_generator_repeats_by_seed_and_draws_every_input() {
    let draw = Draw {
        skills: 3,
        targets: 2,
        server_inputs: true,
    };
    let steps = generate(5, 2_000, draw);
    assert_eq!(steps, generate(5, 2_000, draw));
    assert_ne!(steps, generate(6, 2_000, draw));
    let has = |test: &dyn Fn(Action) -> bool| steps.iter().any(|step| test(step.action));
    assert!(has(&|a| a == Action::AttackOn) && has(&|a| a == Action::AttackOff));
    assert!(has(&|a| a == Action::Cast(2)) && !has(&|a| matches!(a, Action::Cast(3..))));
    assert!(has(&|a| a == Action::Cancel) && has(&|a| a == Action::Stop));
    for gait in [Gait::Walk, Gait::Run, Gait::Back] {
        assert!(has(&|a| matches!(a, Action::Move(g, _) if g == gait)));
    }
    assert!(has(&|a| a == Action::Target(None)) && has(&|a| a == Action::Target(Some(1))));
    assert!(has(&|a| a == Action::Sit) && has(&|a| a == Action::Stand) && has(&|a| a == Action::Weapon));
    assert!(has(&|a| a == Action::Stun) && has(&|a| a == Action::Kill(1)));
    assert!(steps.iter().any(|step| step.wait_ms == 0) && steps.iter().all(|step| step.wait_ms < 2_500));
    let quiet = generate(
        5,
        500,
        Draw {
            server_inputs: false,
            ..draw
        },
    );
    assert!(
        !quiet
            .iter()
            .any(|step| matches!(step.action, Action::Stun | Action::Kill(_)))
    );
}

#[test]
fn tst_053_literal_writes_steps_as_code() {
    let text = literal(&[
        Step::new(0, Action::Move(Gait::Run, 3)),
        Step::new(120, Action::Target(Some(1))),
    ]);
    assert_eq!(
        text,
        "&[\n    Step::new(0, Action::Move(Gait::Run, 3)),\n    Step::new(120, Action::Target(Some(1))),\n]"
    );
}

#[test]
fn tst_053_the_player_sends_requests_and_moves_inside_its_ground() {
    let mut player = Player::new(setup(0, 0));
    assert!(player.act(Action::AttackOn, ms(0)).is_empty(), "no target yet");
    let sent = player.act(Action::Target(Some(0)), ms(0));
    assert_eq!(sent, vec![ClientMessage::Target(Target { target: Some(NPC) })]);
    let sent = player.act(Action::Cast(1), ms(10));
    assert!(
        matches!(&sent[..], [ClientMessage::SkillCast(cast)] if cast.seq == 1 && cast.skill == 203 && cast.target == Some(NPC))
    );
    let sent = player.act(Action::Move(Gait::Run, 0), ms(100));
    assert!(
        matches!(&sent[..], [ClientMessage::MoveInput(input)] if input.mode == MoveMode::Run && input.position == [6.0, 0.0, 4.0])
    );
    assert!(player.report(ms(200)).is_none(), "not due yet");
    let Some(ClientMessage::MoveInput(input)) = player.report(ms(300)) else {
        panic!()
    };
    // 0.2 s at 60% of 4.5 m/s along +z, then held at the ground's edge.
    assert!((input.position[2] - 4.54).abs() < 1e-3, "{input:?}");
    let Some(ClientMessage::MoveInput(input)) = player.report(ms(900)) else {
        panic!()
    };
    assert_eq!(input.position[2], 5.0);
    let sent = player.act(Action::Sit, ms(950));
    assert!(
        matches!(&sent[..], [ClientMessage::MoveInput(stop), ClientMessage::Posture(Posture { sitting: true })] if stop.mode == MoveMode::Stop)
    );
    let sent = player.act(Action::Weapon, ms(1_000));
    assert!(
        matches!(&sent[..], [ClientMessage::ItemMove(item)] if item.serial == 12 && item.from == Pos { area: 1, index: 1 } && item.to == Pos { area: 0, index: 0 })
    );
    let sent = player.act(Action::Weapon, ms(1_100));
    assert!(
        matches!(&sent[..], [ClientMessage::ItemMove(item)] if item.serial == 11 && item.from == Pos { area: 1, index: 1 })
    );
    // A refused swap puts the weapons back where the client showed them.
    player.saw(
        &ServerMessage::ItemResult(ItemResult {
            seq: 2,
            code: ItemCode::Busy,
            detail: None::<ItemDetail>,
        }),
        ms(1_150),
    );
    let sent = player.act(Action::Weapon, ms(1_200));
    assert!(matches!(&sent[..], [ClientMessage::ItemMove(item)] if item.serial == 11));
    assert!(player.act(Action::Stun, ms(1_300)).is_empty());
    // The target slot follows the template's next copy after a death.
    player.saw(
        &ServerMessage::Death(Death {
            id: NPC,
            killer: None,
        }),
        ms(1_400),
    );
    assert_eq!(player.target(0), None);
}

#[test]
fn tst_053_a_clean_run_has_no_findings() {
    let mut player = Player::new(setup(50, 10));
    player.act(Action::Target(Some(0)), ms(0));
    player.act(Action::AttackOn, ms(0));
    for at in [70, 1_070, 2_070] {
        strike(&mut player, at);
    }
    player.act(Action::Cast(0), ms(2_200));
    fire(&mut player, 2_300, 1, 201, Some(1), 1.0);
    stats(&mut player, 2_300, 37);
    strike(&mut player, 3_070);
    player.act(Action::AttackOff, ms(3_100));
    let mut state = end(3_400, 37);
    state.cooldowns = Vec::new();
    assert_eq!(check(player.setup(), player.log(), &state), Vec::new());
}

#[test]
fn tst_053_rule_1_finds_a_lost_and_a_doubled_answer() {
    let mut player = Player::new(setup(0, 0));
    player.act(Action::Target(Some(0)), ms(0));
    player.act(Action::Cast(0), ms(0));
    player.act(Action::Cast(0), ms(2_000));
    fire(&mut player, 2_000, 2, 201, Some(2), 1.0);
    fire(&mut player, 2_050, 3, 201, Some(2), 1.0);
    let found = check(player.setup(), player.log(), &end(4_000, 40));
    assert!(
        found
            .iter()
            .any(|f| f.check == Check::Lost && f.what.contains("seq 1") && f.what.contains("no answer")),
        "{found:?}"
    );
    assert!(
        found
            .iter()
            .any(|f| f.check == Check::Lost && f.what.contains("2 answers")),
        "{found:?}"
    );
}

#[test]
fn tst_053_rule_1_finds_an_attack_with_no_strike() {
    let mut player = Player::new(setup(50, 10));
    player.act(Action::Target(Some(0)), ms(0));
    player.act(Action::AttackOn, ms(0));
    player.act(Action::Stand, ms(3_000));
    let found = check(player.setup(), player.log(), &end(3_500, 40));
    assert!(
        found
            .iter()
            .any(|f| f.check == Check::Lost && f.what.contains("no strike")),
        "{found:?}"
    );
    // A sit in the stretch may pause the swings: no finding then.
    let mut player = Player::new(setup(50, 10));
    player.act(Action::Target(Some(0)), ms(0));
    player.act(Action::AttackOn, ms(0));
    player.act(Action::Sit, ms(100));
    player.act(Action::Stand, ms(3_000));
    let found = checks(&player, &end(3_500, 40));
    assert!(!found.contains(&Check::Lost), "{found:?}");
}

#[test]
fn tst_053_rule_2_allows_jitter_and_finds_a_strike_too_soon() {
    let mut player = Player::new(setup(50, 40));
    player.act(Action::Target(Some(0)), ms(0));
    player.act(Action::AttackOn, ms(0));
    strike(&mut player, 100);
    // 970 ms apart under 40 ms of jitter may still be a whole interval at the server.
    strike(&mut player, 1_070);
    assert!(!checks(&player, &end(1_200, 40)).contains(&Check::Interval));
    strike(&mut player, 1_900);
    assert!(checks(&player, &end(2_000, 40)).contains(&Check::Interval));
}

#[test]
fn tst_053_rule_3_finds_a_fire_after_a_cancel_and_a_strike_after_a_stop() {
    let mut player = Player::new(setup(50, 10));
    player.act(Action::Target(Some(0)), ms(0));
    player.act(Action::Cast(1), ms(0));
    start(&mut player, 100, 1, 203, 1);
    // The cancel reaches the server by 110 ms (plus a tick); the cast fired at 1,040 ms or later.
    player.act(Action::Cancel, ms(50));
    fire(&mut player, 1_100, 1, 203, None, 2.0);
    stats(&mut player, 1_100, 35);
    let found = check(player.setup(), player.log(), &end(1_200, 35));
    assert!(
        found
            .iter()
            .any(|f| f.check == Check::AfterCut && f.what.contains("SkillCancel")),
        "{found:?}"
    );
    // A cancel sent too late to arrive before the fire is no fault.
    let mut player = Player::new(setup(50, 10));
    player.act(Action::Target(Some(0)), ms(0));
    player.act(Action::Cast(1), ms(0));
    start(&mut player, 100, 1, 203, 1);
    player.act(Action::Cancel, ms(1_000));
    fire(&mut player, 1_100, 1, 203, None, 2.0);
    stats(&mut player, 1_100, 35);
    assert!(!checks(&player, &end(1_200, 35)).contains(&Check::AfterCut));
    // A strike surely after the server handled `AttackStop`.
    let mut player = Player::new(setup(50, 10));
    player.act(Action::Target(Some(0)), ms(0));
    player.act(Action::AttackOn, ms(0));
    strike(&mut player, 100);
    player.act(Action::AttackOff, ms(200));
    strike(&mut player, 1_500);
    let found = check(player.setup(), player.log(), &end(1_600, 40));
    assert!(
        found
            .iter()
            .any(|f| f.check == Check::AfterCut && f.what.contains("auto-attack was off")),
        "{found:?}"
    );
    // And a fire after the target's death by the hook.
    let mut player = Player::new(setup(0, 0));
    player.act(Action::Target(Some(0)), ms(0));
    player.act(Action::Cast(1), ms(0));
    start(&mut player, 0, 1, 203, 1);
    player.hooked(Action::Kill(0), Some(NPC), ms(400));
    fire(&mut player, 1_000, 1, 203, None, 2.0);
    let found = check(player.setup(), player.log(), &end(1_200, 35));
    assert!(
        found
            .iter()
            .any(|f| f.check == Check::AfterCut && f.what.contains("gone")),
        "{found:?}"
    );
}

#[test]
fn tst_053_rule_5_explains_a_cooldown_and_flags_an_unexplained_refusal() {
    let mut player = Player::new(setup(50, 10));
    player.act(Action::Target(Some(0)), ms(0));
    player.act(Action::Cast(0), ms(0));
    player.act(Action::Cast(0), ms(0));
    fire(&mut player, 60, 1, 201, Some(1), 1.0);
    stats(&mut player, 60, 37);
    failed(&mut player, 60, 2, 201, SkillCode::Cooldown);
    // The same refusal two seconds later has no cooldown to explain it.
    player.act(Action::Cast(0), ms(3_000));
    failed(&mut player, 3_060, 3, 201, SkillCode::Cooldown);
    // Holding the other weapon explains `weapon`.
    player.act(Action::Weapon, ms(3_100));
    player.act(Action::Cast(1), ms(3_100));
    failed(&mut player, 3_160, 4, 203, SkillCode::Weapon);
    let found = check(player.setup(), player.log(), &end(3_500, 37));
    let refusals: Vec<_> = found.iter().filter(|f| f.check == Check::Refusal).collect();
    assert_eq!(refusals.len(), 1, "{found:?}");
    assert!(refusals[0].what.contains("seq 3"), "{refusals:?}");
    // An interruption with no cause.
    let mut player = Player::new(setup(0, 0));
    player.act(Action::Target(Some(0)), ms(0));
    player.act(Action::Cast(1), ms(0));
    start(&mut player, 0, 1, 203, 1);
    player.saw(
        &ServerMessage::SkillInterrupted(SkillInterrupted {
            caster: ME,
            cast: 1,
            reason: SkillInterruptedReason::Moved,
        }),
        ms(500),
    );
    let found = check(player.setup(), player.log(), &end(600, 40));
    assert!(
        found
            .iter()
            .any(|f| f.check == Check::Refusal && f.what.contains("Moved")),
        "{found:?}"
    );
}

#[test]
fn tst_053_rule_4_compares_mana_cooldowns_and_auto_attack() {
    let mut player = Player::new(setup(50, 10));
    player.act(Action::Target(Some(0)), ms(0));
    player.act(Action::Cast(0), ms(0));
    fire(&mut player, 100, 1, 201, Some(1), 1.0);
    stats(&mut player, 100, 37);
    player.act(Action::AttackOn, ms(200));
    // The fire left the server at 40..50 ms: its cooldown ends at 1,040..1,100 ms.
    let mut state = end(300, 37);
    state.attacking = true;
    state.cooldowns = vec![(Key::new(WireKey::Skill, 201), ms(760))];
    assert_eq!(check(player.setup(), player.log(), &state), Vec::new());
    let mut wrong = state.clone();
    wrong.mp = 36;
    wrong.attacking = false;
    wrong.cooldowns = vec![(Key::new(WireKey::Skill, 201), ms(1_500))];
    let found = check(player.setup(), player.log(), &wrong);
    assert_eq!(
        found.iter().filter(|f| f.check == Check::EndState).count(),
        3,
        "{found:?}"
    );
    wrong.cooldowns.clear();
    wrong.mp = 37;
    wrong.attacking = true;
    let found = check(player.setup(), player.log(), &wrong);
    assert!(
        found.iter().any(|f| f.what.contains("the server has none")),
        "{found:?}"
    );
}

#[test]
fn tst_053_shrink_finds_the_shortest_failing_steps_and_keeps_their_times() {
    let steps: Vec<Step> = (0..40)
        .map(|n| Step::new(10, if n % 7 == 3 { Action::Cancel } else { Action::Stand }))
        .collect();
    // Fails with two cancels, the second at least 100 ms in: the times of the kept steps stay.
    let mut runs = 0;
    let fails = |candidate: &[Step]| {
        runs += 1;
        let mut at = 0_u32;
        let mut cancels = Vec::new();
        for step in candidate {
            at += u32::from(step.wait_ms);
            if step.action == Action::Cancel {
                cancels.push(at);
            }
        }
        cancels.len() >= 2 && cancels[1] >= 100
    };
    let shrunk = shrink(&steps, fails);
    assert_eq!(shrunk.len(), 2, "{shrunk:?}");
    assert!(shrunk.iter().all(|step| step.action == Action::Cancel));
    assert!(u32::from(shrunk[0].wait_ms) + u32::from(shrunk[1].wait_ms) >= 100);
    assert!(runs < 200, "{runs}");
}
