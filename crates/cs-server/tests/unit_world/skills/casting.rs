//! Casting (specs/47 §3): checks, aims, cast times, fire, costs, cooldowns, interruptions and
//! cancels. Ports of the socket tests in `tests/zone/skills_cast.rs`.

use super::*;

/// SKS-031 and SKS-040: each check answers its own `SkillFailed` code with the request's `seq`
/// (a rule's refusal carries its `Detail`); protection is `not_allowed`, a stun `stunned`.
/// SKS-032: `target`, `friend_or_self`, `target_or_self`, `ground` and `around_self` resolve
/// the target as the table says and `affects` refuses the rest `bad_target`. SKS-039: dead item
/// casts pay their costs and a `usable_dead` resurrection item answers with `Respawn`.
#[tokio::test]
async fn sks_031_032_040_check_order_aim_affects_codes_and_dead_item_costs() {
    let _timed = Timed::start("sks_032_040");
    let mut a = Arena::start(1, false, false).await;
    for (skill, target, point, code) in [
        (99, None, None, SkillCode::Unknown),
        (11, None, None, SkillCode::NotKnown),
        (16, None, None, SkillCode::Zone),
        (12, None, None, SkillCode::Weapon),
        (13, None, None, SkillCode::NoMp),
        (14, None, None, SkillCode::NoHp),
        (15, None, None, SkillCode::NoItem),
        (6, None, None, SkillCode::NoTarget),
        (6, Some(a.passive), None, SkillCode::BadTarget),
        (6, Some(a.peer), None, SkillCode::BadTarget),
        (6, Some(a.owner), None, SkillCode::BadTarget),
        (7, None, Some([-1.0, 0.0, 0.0]), SkillCode::BadTarget),
        (7, None, None, SkillCode::NoTarget),
        (17, Some(a.owner), None, SkillCode::NoTarget),
        (18, Some(a.peer), None, SkillCode::BadTarget),
        (19, Some(a.peer), None, SkillCode::BadTarget),
        (23, None, None, SkillCode::BadTarget),
        (24, Some(a.owner), None, SkillCode::BadTarget),
        (25, Some(a.peer), None, SkillCode::BadTarget),
        (27, Some(a.peer), None, SkillCode::BadTarget),
        (20, None, None, SkillCode::NotAllowed),
    ] {
        a.caster.skill_cast(request(skill, target, point)).unwrap();
        let refusal = failed(&mut a.caster, code).await;
        assert_eq!((refusal.seq, refusal.cast), (Some(skill as u16), None));
        if skill == 20 {
            assert_eq!(refusal.detail.unwrap().text, "skills.test_refused");
        }
    }
    a.command(Command::Protect(a.owner, true)).await;
    a.caster.skill_cast(request(12, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::NotAllowed).await;
    a.command(Command::Protect(a.owner, false)).await;
    assert!(
        a.server
            .set_character_movement_locks_for_test(WORLD, 1, a.character, [true, false, false])
            .await
    );
    a.caster.skill_cast(request(12, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Stunned).await;
    assert!(
        a.server
            .set_character_movement_locks_for_test(WORLD, 1, a.character, [false, false, true])
            .await
    );
    a.caster.skill_cast(request(99, None, None)).unwrap();
    a.quiet_cast().await;
    assert!(
        a.server
            .set_character_movement_locks_for_test(WORLD, 1, a.character, [false; 3])
            .await
    );

    for (skill, named, resolved) in [
        (3, Some(a.peer), Some(a.peer)),
        (23, Some(a.npc), Some(a.npc)),
        (24, Some(a.peer), Some(a.peer)),
        (25, Some(a.owner), Some(a.owner)),
        (26, None, None),
    ] {
        a.caster.skill_cast(request(skill, named, None)).unwrap();
        let shot = fire(&mut a.caster, skill).await;
        assert_eq!((shot.target, shot.seq), (resolved, Some(skill as u16)));
        effect(&mut a.caster, shot.cast).await;
    }
    a.caster.use_item(use_item(3, 13, Some(GROUND))).unwrap();
    let shot = fire(&mut a.caster, 32).await;
    assert_eq!(
        (shot.item, shot.point, shot.seq),
        (Some(9004), Some(GROUND), None)
    );
    assert_eq!(effect(&mut a.caster, shot.cast).await.entries[0].hp, -2);
    item_ok(&mut a.caster, 3).await;

    a.command(Command::Kill(a.peer)).await;
    a.caster.skill_cast(request(19, Some(a.peer), None)).unwrap();
    let shot = fire(&mut a.caster, 19).await;
    effect(&mut a.caster, shot.cast).await;
    a.command(Command::Kill(a.owner)).await;
    a.caster.skill_cast(request(31, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Dead).await;
    a.caster.use_item(use_item(2, 12, None)).unwrap();
    let failure = failed(&mut a.caster, SkillCode::NoHp).await;
    assert_eq!(failure.seq, None);
    item_ok(&mut a.caster, 2).await;
    assert!(a.server.has_items_for_test(WORLD, 1, a.character, 9003, 1).await);
    a.caster.use_item(use_item(1, 11, None)).unwrap();
    let shot = fire(&mut a.caster, 21).await;
    assert_eq!(
        (shot.item, shot.target, shot.seq),
        (Some(9002), Some(a.owner), None)
    );
    assert_eq!(effect(&mut a.caster, shot.cast).await.entries[0].hp, 50);
    let hp = world_message(&mut a.caster, |message| match message {
        ServerMessage::Respawn(respawn) => Some(respawn.hp),
        _ => None,
    })
    .await;
    assert_eq!(hp, 50);
    item_ok(&mut a.caster, 1).await;
    assert!(!a.server.has_items_for_test(WORLD, 1, a.character, 9002, 1).await);
    a.server.shutdown().await.unwrap();
}

/// SKS-032 (Q-1434), the server half of T-SKC-05: `party_pick` takes the caster even without a
/// party; a player outside the caster's party is refused and nothing named is `no_target`.
#[tokio::test]
async fn sks_032_q_1434_party_pick_takes_the_caster_without_a_party() {
    let _timed = Timed::start("sks_032_party");
    let mut a = Arena::start(1, false, false).await;
    a.caster.skill_cast(request(39, Some(a.owner), None)).unwrap();
    let shot = fire(&mut a.caster, 39).await;
    assert_eq!((shot.target, shot.seq), (Some(a.owner), Some(39)));
    effect(&mut a.caster, shot.cast).await;
    for (target, code) in [(Some(a.peer), SkillCode::BadTarget), (None, SkillCode::NoTarget)] {
        a.caster.skill_cast(request(39, target, None)).unwrap();
        let refusal = failed(&mut a.caster, code).await;
        assert_eq!((refusal.seq, refusal.cast), (Some(39), None));
    }
    a.server.shutdown().await.unwrap();
}

/// SKS-030: a cast with a cast time sends `SkillCastStart` to the caster and its observers, then
/// `SkillFire` and `SkillEffect`. SKS-034: the cast time divides by `cast_speed` (factor 2: 1 s;
/// factor 0: 60 s) and the main cast fires at the start tick + the cast time in ticks; a background
/// cast runs beside it, a second main or the same background skill is `busy`. SKS-036: range is
/// checked with its tolerance, the mp and item costs are taken at fire. SKS-037: `SkillFire` carries
/// the cooldown to the caster only, the skill and the global cooldown refuse until they end.
#[tokio::test]
async fn sks_030_034_036_037_fire_ticks_background_range_costs_and_cooldowns() {
    let _timed = Timed::start("sks_034_037");
    let mut a = Arena::start(2, true, true).await;
    a.command(Command::MoveNpc(a.npc, [10.1, 0.0, 4.0])).await;
    a.caster.skill_cast(request(1, Some(a.npc), None)).unwrap();
    failed(&mut a.caster, SkillCode::TooFar).await;
    a.command(Command::MoveNpc(a.npc, GROUND)).await;
    a.caster.skill_cast(request(1, Some(a.npc), None)).unwrap();
    let main = start(&mut a.caster, 1).await;
    assert_eq!((main.cast_time, main.seq), (1.0, Some(1)));
    let observer = start(&mut a.observer, 1).await;
    assert_eq!((observer.cast, observer.seq), (main.cast, None));
    a.caster.skill_cast(request(30, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Busy).await;
    a.caster.skill_cast(request(2, None, None)).unwrap();
    let background = start(&mut a.caster, 2).await;
    a.caster.skill_cast(request(2, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Busy).await;
    a.tick(4).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(fire(&mut a.caster, 2).await.cast, background.cast);
    effect(&mut a.caster, background.cast).await;
    a.tick(14).await;
    a.quiet_cast().await;
    assert_eq!(a.mp().await, 50);

    a.tick(1).await;
    let mut saw_cost = false;
    let shot = timeout(WATCHDOG, async {
        loop {
            match a.caster.recv().await.unwrap() {
                ServerMessage::InventoryUpdate(value) if value.reason == InventoryReason::Skill => {
                    saw_cost = true
                }
                ServerMessage::SkillFire(value) => break value,
                other => assert!(!casting(&other), "{other:?}"),
            }
        }
    })
    .await
    .unwrap();
    assert!(saw_cost);
    assert_eq!((shot.cast, shot.cooldown, shot.seq), (main.cast, Some(2.0), None));
    let landing = effect(&mut a.caster, shot.cast).await;
    assert_eq!(
        (landing.entries[0].hp, landing.entries[0].result),
        (-9, SkillHitResult::Hit)
    );
    assert_eq!(a.mp().await, 46);
    start(&mut a.observer, 2).await;
    fire(&mut a.observer, 2).await;
    effect(&mut a.observer, background.cast).await;
    assert_eq!(fire(&mut a.observer, 1).await.cooldown, None);
    assert_eq!(effect(&mut a.observer, main.cast).await, landing);
    a.caster.skill_cast(request(31, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Cooldown).await;
    a.tick(10).await;
    a.caster.skill_cast(request(31, None, None)).unwrap();
    let shot = fire(&mut a.caster, 31).await;
    effect(&mut a.caster, shot.cast).await;
    a.tick(29).await;
    a.caster.skill_cast(request(30, None, None)).unwrap();
    failed(&mut a.caster, SkillCode::Cooldown).await;
    a.tick(1).await;
    a.caster.skill_cast(request(30, None, None)).unwrap();
    let shot = fire(&mut a.caster, 30).await;
    effect(&mut a.caster, shot.cast).await;
    a.server.shutdown().await.unwrap();

    let mut zero = Arena::start(0, true, false).await;
    zero.caster.skill_cast(request(1, Some(zero.npc), None)).unwrap();
    let cast = start(&mut zero.caster, 1).await;
    assert_eq!(cast.cast_time, 60.0);
    zero.tick(1_199).await;
    zero.quiet_cast().await;
    zero.tick(1).await;
    assert_eq!(fire(&mut zero.caster, 1).await.cast, cast.cast);
    zero.server.shutdown().await.unwrap();
}

/// SKS-037 (`miss_resets_cooldown`): a cast whose every strike missed frees its key with
/// `Cooldowns` 0 remaining, unless a later fire owns the running key; a heal or an empty area frees
/// nothing. SKS-052: the `strike` grade comes from `skill_hit` (a `miss` entry).
#[tokio::test]
async fn sks_037_052_a_missed_strike_frees_only_the_owning_cooldown() {
    let _timed = Timed::start("sks_037_miss");
    let mut a = Arena::start(1, false, false).await;
    a.caster.skill_cast(request(28, Some(a.npc), None)).unwrap();
    let shot = fire(&mut a.caster, 28).await;
    assert_eq!(
        effect(&mut a.caster, shot.cast).await.entries[0].result,
        SkillHitResult::Miss
    );
    assert!(
        matches!(next(&mut a.caster).await, ServerMessage::Cooldowns(value)
        if !value.full && value.entries[0].key == CooldownKey::Skill && value.entries[0].id == 28
            && value.entries[0].remaining == 0.0)
    );

    a.caster.skill_cast(request(4, Some(a.npc), None)).unwrap();
    let old = fire(&mut a.caster, 4).await;
    a.tick(10).await;
    a.caster.skill_cast(request(5, None, None)).unwrap();
    let newer = fire(&mut a.caster, 5).await;
    effect(&mut a.caster, newer.cast).await;
    a.tick(30).await;
    assert_eq!(
        effect(&mut a.caster, old.cast).await.entries[0].result,
        SkillHitResult::Miss
    );
    a.caster.skill_cast(request(4, Some(a.npc), None)).unwrap();
    failed(&mut a.caster, SkillCode::Cooldown).await;

    a.command(Command::Strike {
        attacker: a.npc,
        target: a.owner,
    })
    .await;
    for (skill, point) in [(3, None), (29, Some([30.0, 0.0, 4.0]))] {
        a.caster.skill_cast(request(skill, None, point)).unwrap();
        let shot = fire(&mut a.caster, skill).await;
        let result = effect(&mut a.caster, shot.cast).await;
        if skill == 3 {
            assert_eq!(result.entries[0].hp, 10);
        } else {
            assert!(result.entries.is_empty());
        }
        a.caster.skill_cast(request(skill, None, point)).unwrap();
        failed(&mut a.caster, SkillCode::Cooldown).await;
    }
    a.server.shutdown().await.unwrap();
}

/// SKS-034: `skill_timing` gives the cast time and `fire_at`; the main cast fires at the start
/// tick + ⌈cast time × f × 20⌉ (at least one tick), a background cast at its full time.
#[tokio::test]
async fn sks_034_main_cast_fires_at_the_rule_strike_tick() {
    let _timed = Timed::start("sks_034_fire_at");
    let mut a = Arena::with_rules(
        1,
        false,
        false,
        false,
        r#"
rules.skill_timing = function(caster, skill)
    local fraction = if skill.id == 33 then 0 else 0.5
    return {cast_time = 0.55, cooldown = 0, fire_at = fraction}
end
"#,
        "",
    )
    .await;
    a.caster.skill_cast(request(10, Some(a.npc), None)).unwrap();
    let main = start(&mut a.caster, 10).await;
    assert_eq!(main.cast_time, 0.55);
    a.caster.skill_cast(request(2, None, None)).unwrap();
    let background = start(&mut a.caster, 2).await;
    assert_eq!(background.cast_time, main.cast_time);
    a.tick(5).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(fire(&mut a.caster, 10).await.cast, main.cast);
    effect(&mut a.caster, main.cast).await;
    a.tick(4).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(fire(&mut a.caster, 2).await.cast, background.cast);
    effect(&mut a.caster, background.cast).await;
    a.caster.skill_cast(request(33, None, None)).unwrap();
    let at_start = start(&mut a.caster, 33).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(fire(&mut a.caster, 33).await.cast, at_start.cast);
    a.server.shutdown().await.unwrap();
}

/// SKS-035: a main cast is interrupted when the caster moves, is hit past `cast_keep`, is
/// stunned, cancels, loses its target or dies, with `SkillInterrupted` to the caster and its
/// observers and no cost. SKS-036: at fire the range is checked again: `SkillFailed { too_far }`,
/// then `SkillInterrupted { failed }`, and nothing is paid.
#[tokio::test]
async fn sks_035_036_interruptions_and_fire_recheck() {
    let _timed = Timed::start("sks_035");
    let mut a = Arena::start(1, false, false).await;
    a.caster.skill_cast(request(9, Some(a.npc), None)).unwrap();
    let moved = start(&mut a.caster, 9).await;
    a.caster.move_input(walk(ORIGIN, 1, MoveMode::Run)).unwrap();
    zone_barrier(&mut a.caster, a.npc, casting).await;
    a.tick(1).await;
    interrupted(&mut a.caster, moved.cast, SkillInterruptedReason::Moved).await;

    a.caster.skill_cast(request(9, Some(a.npc), None)).unwrap();
    let hit = start(&mut a.caster, 9).await;
    a.command(Command::Strike {
        attacker: a.npc,
        target: a.owner,
    })
    .await;
    interrupted(&mut a.caster, hit.cast, SkillInterruptedReason::Hit).await;

    a.caster.skill_cast(request(9, Some(a.npc), None)).unwrap();
    let stunned = start(&mut a.caster, 9).await;
    assert!(
        a.server
            .set_character_movement_locks_for_test(WORLD, 1, a.character, [true, false, false])
            .await
    );
    interrupted(&mut a.caster, stunned.cast, SkillInterruptedReason::Stunned).await;
    assert!(
        a.server
            .set_character_movement_locks_for_test(WORLD, 1, a.character, [false; 3])
            .await
    );

    a.caster.skill_cast(request(9, Some(a.npc), None)).unwrap();
    let cancelled = start(&mut a.caster, 9).await;
    a.caster.skill_cancel().unwrap();
    interrupted(&mut a.caster, cancelled.cast, SkillInterruptedReason::Cancelled).await;
    assert_eq!(a.mp().await, 50);

    a.caster.skill_cast(request(10, Some(a.npc), None)).unwrap();
    let retained = start(&mut a.caster, 10).await;
    a.command(Command::Strike {
        attacker: a.npc,
        target: a.owner,
    })
    .await;
    a.quiet_cast().await;
    a.command(Command::MoveNpc(a.npc, [14.0, 0.0, 4.0])).await;
    a.tick(40).await;
    assert_eq!(
        failed(&mut a.caster, SkillCode::TooFar).await.cast,
        Some(retained.cast)
    );
    interrupted(&mut a.caster, retained.cast, SkillInterruptedReason::Failed).await;
    for (cast, reason) in [
        (moved, SkillInterruptedReason::Moved),
        (hit, SkillInterruptedReason::Hit),
        (stunned, SkillInterruptedReason::Stunned),
        (cancelled, SkillInterruptedReason::Cancelled),
        (retained, SkillInterruptedReason::Failed),
    ] {
        assert_eq!(start(&mut a.observer, cast.skill).await.cast, cast.cast);
        interrupted(&mut a.observer, cast.cast, reason).await;
    }
    assert_eq!(a.mp().await, 50);

    a.caster.skill_cast(request(9, Some(a.npc), None)).unwrap();
    let lost = start(&mut a.caster, 9).await;
    a.command(Command::Kill(a.npc)).await;
    interrupted(&mut a.caster, lost.cast, SkillInterruptedReason::TargetLost).await;
    assert_eq!(a.mp().await, 50);
    a.caster.skill_cast(request(9, Some(a.passive), None)).unwrap();
    failed(&mut a.caster, SkillCode::BadTarget).await;
    a.caster.skill_cast(request(33, None, None)).unwrap();
    let dying = start(&mut a.caster, 33).await;
    a.command(Command::Kill(a.owner)).await;
    interrupted(&mut a.caster, dying.cast, SkillInterruptedReason::Died).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-035: a strike that kills the caster ends its main cast as `died`, not `hit`; the hit roll
/// is only made for a target the strike leaves alive.
#[tokio::test]
async fn sks_035_a_killing_strike_interrupts_the_cast_as_died() {
    let _timed = Timed::start("sks_035_killing_strike");
    let mut a = Arena::with_rules(
        1,
        false,
        false,
        false,
        "rules.damage = function() return {hp = 100, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end",
        "",
    )
    .await;
    a.caster.skill_cast(request(9, Some(a.npc), None)).unwrap();
    let dying = start(&mut a.caster, 9).await;
    a.command(Command::Strike {
        attacker: a.npc,
        target: a.owner,
    })
    .await;
    interrupted(&mut a.caster, dying.cast, SkillInterruptedReason::Died).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-035 `hit` under the default `skills.interrupt_on` (Q-1605): a monster strike that takes
/// no hp does not roll the hit interruption, even on a cast with `cast_keep` 0.
#[tokio::test]
async fn sks_035_q_1605_a_strike_for_no_hp_does_not_interrupt_by_default() {
    let _timed = Timed::start("sks_035_no_hp");
    let mut a = Arena::with_rules(
        1,
        false,
        false,
        false,
        r#"
rules.hit_chance = function() return "miss" end
rules.damage = function() return {hp = 0, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end
"#,
        "",
    )
    .await;
    let cast = own_start(&mut a, 9).await;
    a.command(Command::Strike {
        attacker: a.npc,
        target: a.owner,
    })
    .await;
    assert_eq!(interruptions(&mut a, cast).await, []);
    a.caster.skill_cancel().unwrap();
    assert_eq!(
        interruptions(&mut a, cast).await,
        [SkillInterruptedReason::Cancelled]
    );
    a.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn sks_035_silence_status_interrupts_without_cost_or_cooldown() {
    let _timed = Timed::start("sks_035_silence");
    let mut a = Arena::start(1, false, false).await;
    let npc = a.npc;
    a.caster.skill_cast(request(9, Some(npc), None)).unwrap();
    let main = start(&mut a.caster, 9).await;
    start(&mut a.observer, 9).await;
    let silence = land(&mut a.observer, 109, Some(a.owner), None).await;
    assert_eq!(silence.entries[0].result, SkillHitResult::Hit);
    assert_eq!(fire(&mut a.caster, 109).await.cast, silence.cast);
    effect(&mut a.caster, silence.cast).await;
    let status = status_update(&mut a.caster).await;
    assert_eq!(status.set[0].status, 9);
    interrupted(&mut a.caster, main.cast, SkillInterruptedReason::Silenced).await;
    assert_eq!(a.mp().await, 50);
    a.caster.status_cancel(status.set[0].instance).unwrap();
    status_update(&mut a.caster).await;
    a.caster.skill_cast(request(9, Some(npc), None)).unwrap();
    start(&mut a.caster, 9).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-041: `SkillCancel` and `StatusCancel` with nothing to end are ignored; a dead caster's
/// main cast under `usable_dead` is cancellable as usual.
#[tokio::test]
async fn sks_041_cancels_without_an_instance_and_while_dead() {
    let _timed = Timed::start("sks_041_dead");
    let mut a = Arena::start(1, false, false).await;
    a.caster.skill_cancel().unwrap();
    a.caster.status_cancel(777).unwrap();
    a.quiet_cast().await;

    a.command(Command::Kill(a.owner)).await;
    a.caster.status_cancel(777).unwrap();
    a.caster.skill_cast(request(33, None, None)).unwrap();
    let active = start(&mut a.caster, 33).await;
    a.caster.skill_cancel().unwrap();
    interrupted(&mut a.caster, active.cast, SkillInterruptedReason::Cancelled).await;
    a.tick(40).await;
    session_barrier(&mut a.caster, casting).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-041: `StatusCancel` ends the sender's own instance when `cancellable` allows it
/// (`beneficial`: a beneficial one only; `never`: none); another entity's instance is ignored, and
/// a dead character may still cancel.
#[tokio::test]
async fn sks_041_status_cancel_follows_cancellable_and_ownership() {
    let _timed = Timed::start("sks_041_status");
    let mut a = Arena::start(1, false, false).await;
    let owner = a.owner;
    let other = a.peer;
    let harmful = own_status(&mut a.caster, 135, owner).await;
    let locked = own_status(&mut a.caster, 119, owner).await;
    zone_barrier(&mut a.observer, a.npc, |_| false).await;
    let peer = own_status(&mut a.observer, 124, other).await;
    zone_barrier(&mut a.caster, a.npc, |_| false).await;
    for rejected in [&harmful, &locked, &peer] {
        a.caster.status_cancel(rejected.instance).unwrap();
        zone_barrier(&mut a.caster, a.npc, no_status_or_cast).await;
    }
    a.observer.status_cancel(peer.instance).unwrap();
    assert_eq!(status_update(&mut a.observer).await.removed, [peer.instance]);
    let cancellable = own_status(&mut a.caster, 140, owner).await;
    assert!(!cancellable.beneficial && cancellable.cancellable);
    a.command(Command::Kill(owner)).await;
    assert_eq!(status_update(&mut a.caster).await.removed, [harmful.instance]);
    a.caster.status_cancel(cancellable.instance).unwrap();
    assert_eq!(status_update(&mut a.caster).await.removed, [cancellable.instance]);
    a.server.shutdown().await.unwrap();
}

/// Skills 901 to 903 of the SKS-035 interruption test: an unflagged 15 hp spell, a flagged over-time skill
/// (2 hp, then two ticks of 2 hp at 0.5 s) and a flagged strike (the `damage` rule's 10 hp).
const INTERRUPT_SKILLS: &str = r#"
[[row]]
id = 901
name = "test.unflagged_spell"
aim = "target"
affects = "enemies"
range_mode = "unlimited"

[[row]]
id = 902
name = "test.flagged_over_time"
aim = "target"
affects = "enemies"
range_mode = "unlimited"
flags = ["interrupts_casts"]

[[row]]
id = 903
name = "test.flagged_strike"
aim = "target"
affects = "enemies"
range_mode = "unlimited"
flags = ["interrupts_casts"]
"#;

const INTERRUPT_EFFECTS: &str = r#"
[[row]]
skill = 901
order = 0
kind = "spell"
hit_mode = "always"
amount = -15

[[row]]
skill = 902
order = 0
kind = "over_time"
hit_mode = "always"
amount = -2
status = 6
total = -4
duration = 1
interval = 0.5

[[row]]
skill = 903
order = 0
kind = "strike"
hit_mode = "always"
"#;

/// The caster's own `SkillCastStart` of `skill`, skipping the observer's casts.
async fn own_start(a: &mut Arena, skill: u32) -> u32 {
    let owner = a.owner;
    a.caster.skill_cast(request(skill, Some(a.npc), None)).unwrap();
    world_message(&mut a.caster, |message| match message {
        ServerMessage::SkillCastStart(value) if value.caster == owner && value.skill == skill => {
            Some(value.cast)
        }
        _ => None,
    })
    .await
}

/// The reasons of every `SkillInterrupted` of `cast` the caster was sent before a zone round trip.
async fn interruptions(a: &mut Arena, cast: u32) -> Vec<SkillInterruptedReason> {
    let npc = a.npc;
    a.caster.target_hp(npc).unwrap();
    timeout(WATCHDOG, async {
        let mut seen = Vec::new();
        loop {
            match a.caster.recv().await.unwrap() {
                ServerMessage::TargetHp(reply) if reply.id == npc => return seen,
                ServerMessage::SkillInterrupted(value) if value.cast == cast => seen.push(value.reason),
                _ => {}
            }
        }
    })
    .await
    .unwrap()
}

/// The observer casts an instant skill on the caster; waits for its `SkillEffect`.
async fn hit_caster(a: &mut Arena, skill: u32) -> SkillEffect {
    let (owner, peer) = (a.owner, a.peer);
    a.observer.skill_cast(request(skill, Some(owner), None)).unwrap();
    world_message(&mut a.observer, |message| match message {
        ServerMessage::SkillEffect(value) if value.skill == skill && value.caster == Some(peer) => {
            Some(value)
        }
        _ => None,
    })
    .await
}

/// SKS-035 `hit` under `skills.interrupt_on = strikes_and_flagged` (Q-1605), on
/// synthetic rows. With `cast_keep` 0: a monster strike graded `miss` (0 hp) interrupts
/// (`SkillInterrupted { hit }`); an unflagged 15 hp spell does not; a flagged skill's hit and its
/// over-time tick do; a flagged strike skill does. With `cast_keep` 100 none of them interrupts.
#[tokio::test]
async fn sks_035_q_1605_strikes_and_flagged_skills_roll_the_hit_interruption() {
    let _timed = Timed::start("sks_035_interrupt");
    use SkillInterruptedReason::Hit;
    let skills = format!(
        "{}\n{}\n{INTERRUPT_SKILLS}",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let effects = format!(
        "{}\n{}\n{INTERRUPT_EFFECTS}",
        include_str!("../../zone/skills_cast_effects.toml"),
        include_str!("../../zone/skills_effects_rows.toml"),
    );
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            rules: r#"
rules.hit_chance = function() return "miss" end
rules.damage = function(attacker, target, action)
    local hp = if action.grade == "miss" then 0 else 10
    return { hp = hp, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0 }
end
rules.relation = function(a, b)
    if a.id == b.id then return "self" end
    return "enemy"
end
"#,
            settings: "interrupt_on = 'strikes_and_flagged'",
            files: &[
                ("tables/skills.toml", &skills),
                ("tables/skill_effects.toml", &effects),
            ],
            ..ArenaExtras::default()
        },
    )
    .await;
    let monster_miss = async |a: &Arena| {
        a.command(Command::Strike {
            attacker: a.npc,
            target: a.owner,
        })
        .await;
    };

    // `cast_keep` 0 (skill 9).
    let cast = own_start(&mut a, 9).await;
    monster_miss(&a).await;
    assert_eq!(interruptions(&mut a, cast).await, [Hit], "a monster's miss");

    let cast = own_start(&mut a, 9).await;
    let spell = hit_caster(&mut a, 901).await;
    assert_eq!(
        (spell.entries[0].result, spell.entries[0].hp),
        (SkillHitResult::Hit, -15)
    );
    assert_eq!(interruptions(&mut a, cast).await, [], "an unflagged spell");
    a.caster.skill_cancel().unwrap();
    assert_eq!(
        interruptions(&mut a, cast).await,
        [SkillInterruptedReason::Cancelled]
    );

    let cast = own_start(&mut a, 9).await;
    hit_caster(&mut a, 902).await;
    assert_eq!(interruptions(&mut a, cast).await, [Hit], "a flagged hit");
    let cast = own_start(&mut a, 9).await;
    a.tick(10).await;
    assert_eq!(interruptions(&mut a, cast).await, [Hit], "a flagged skill's tick");
    a.tick(10).await;

    let cast = own_start(&mut a, 9).await;
    hit_caster(&mut a, 903).await;
    assert_eq!(interruptions(&mut a, cast).await, [Hit], "a flagged strike skill");

    // `cast_keep` 100 (skill 10): nothing interrupts.
    let cast = own_start(&mut a, 10).await;
    monster_miss(&a).await;
    hit_caster(&mut a, 901).await;
    hit_caster(&mut a, 902).await;
    a.tick(10).await;
    hit_caster(&mut a, 903).await;
    assert_eq!(interruptions(&mut a, cast).await, []);
    a.caster.skill_cancel().unwrap();
    assert_eq!(
        interruptions(&mut a, cast).await,
        [SkillInterruptedReason::Cancelled]
    );
    a.server.shutdown().await.unwrap();
}

/// WAR-120 `skill` for harmful skills (SKS-032, ZON-101 `[[area]]`, Q-1604), on
/// synthetic rows: `strike_allowed` sees `skill = true` for a harmful skill on a player, and the
/// rule here refuses harmful skills on a target standing on a server 431 area. The observer's
/// 15 hp spell on the caster, who stands on it, fails SKS-032 (`SkillFailed { bad_target }`) and
/// takes nothing; the caster's on the observer, outside it, hits.
#[tokio::test]
async fn war_120_q_1604_harmful_skills_pass_skill_to_strike_allowed() {
    let _timed = Timed::start("wld_110_areas_skill");
    let skills = format!(
        "{}\n{}\n{INTERRUPT_SKILLS}",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let effects = format!(
        "{}\n{}\n{INTERRUPT_EFFECTS}",
        include_str!("../../zone/skills_cast_effects.toml"),
        include_str!("../../zone/skills_effects_rows.toml"),
    );
    // The caster stands at (6, 4), inside the area; the observer at (9, 4), outside it.
    let zone = format!(
        "{}\n[[area]]\ncode = 431\nrect = [5.0, 3.0, 7.0, 5.0]\n",
        include_str!("../../zone/combat_spawns.toml"),
    );
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            rules: r#"
rules.relation = function(a, b)
    if a.id == b.id then return "self" end
    return "enemy"
end
rules.strike_allowed = function(attacker, target, skill)
    if not skill then return true end
    for _, code in ipairs(target.areas or {}) do
        if code == 431 then return false end
    end
    return true
end
"#,
            files: &[
                ("tables/skills.toml", &skills),
                ("tables/skill_effects.toml", &effects),
                ("zones/synthetic.cszsrv", &zone),
            ],
            ..ArenaExtras::default()
        },
    )
    .await;
    let (owner, peer) = (a.owner, a.peer);
    a.command(Command::WatchRuleInputs(vec!["strike_allowed".into()]))
        .await;
    let hp = async |a: &Arena, id| {
        let Reply::PlayerVitals { hp, .. } = a.command(Command::PlayerVitals(id)).await else {
            unreachable!()
        };
        hp
    };

    a.observer.skill_cast(request(901, Some(owner), None)).unwrap();
    let refused = world_message(&mut a.observer, |message| match message {
        ServerMessage::SkillFailed(value) => Some(value),
        ServerMessage::SkillEffect(value) if value.caster == Some(peer) => panic!("{value:?}"),
        _ => None,
    })
    .await;
    assert_eq!((refused.skill, refused.code), (901, SkillCode::BadTarget));
    assert_eq!(hp(&a, owner).await, 100);

    a.caster.skill_cast(request(901, Some(peer), None)).unwrap();
    let landed = world_message(&mut a.caster, |message| match message {
        ServerMessage::SkillEffect(value) if value.skill == 901 && value.caster == Some(owner) => Some(value),
        _ => None,
    })
    .await;
    assert_eq!(
        (landed.entries[0].result, landed.entries[0].hp),
        (SkillHitResult::Hit, -15)
    );
    assert_eq!(hp(&a, peer).await, 85);

    let Reply::RuleInputs(inputs) = a.command(Command::TakeRuleInputs).await else {
        unreachable!()
    };
    let calls = &inputs["strike_allowed"];
    assert!(!calls.is_empty());
    assert!(
        calls.iter().all(|args| args[2] == cs_script::Value::Bool(true)),
        "{calls:?}"
    );
    a.server.shutdown().await.unwrap();
}
