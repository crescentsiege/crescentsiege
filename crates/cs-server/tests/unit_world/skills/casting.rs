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

/// SKS-034 (Q-2390): a main cast fires at exactly the start tick + ⌈(cast time × `fire_at` +
/// `fire_delay`) × 20⌉, never a tick earlier. With a 0.55 s cast time: `fire_at` 1 and
/// `fire_delay` 0, or no `fire_delay`, fire after 11 ticks; `fire_delay` 0.2 after 15; `fire_at`
/// 0.5 after 6, and 10 with the delay. `SkillCastStart` still carries the cast time alone. The
/// delay is bounded as the other outputs are: 5 s is taken (111 ticks); above it the rule's answer
/// is refused and the row's 2 s column decides (40 ticks). A background cast has no action to
/// blend and fires after its 11 ticks whatever the delay, and a cast with a cast time of 0 ignores
/// it and fires at once.
#[tokio::test]
async fn sks_034_q_2390_a_main_cast_fires_its_fire_delay_later() {
    let _timed = Timed::start("sks_034_q_2390_fire_delay");
    // Skill id, `fire_at`, `fire_delay` (absent for none), cast time, ticks to the fire.
    let cases = [
        (300, "1", Some("0"), 0.55, 11),
        (301, "1", None, 0.55, 11),
        (302, "1", Some("0.2"), 0.55, 15),
        (303, "0.5", Some("0"), 0.55, 6),
        (304, "0.5", Some("0.2"), 0.55, 10),
        (305, "1", Some("5"), 0.55, 111),
        (306, "1", Some("5.01"), 2.0, 40),
    ];
    let mut skills = format!(
        "{}\n{}\n",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let mut rules = String::from("rules.skill_timing = function(caster, skill)\n");
    for (id, fire_at, fire_delay, _, _) in cases {
        skills.push_str(&format!(
            "[[row]]\nid = {id}\nname = \"test.fire_delay_{id}\"\naim = \"self\"\naffects = \"self\"\ncast_time = 2\n"
        ));
        let delay = fire_delay.map_or(String::new(), |delay| format!(", fire_delay = {delay}"));
        rules.push_str(&format!(
            "    if skill.id == {id} then return {{cast_time = 0.55, cooldown = 0, fire_at = {fire_at}{delay}}} end\n"
        ));
    }
    rules.push_str(
        "    local time = if skill.id == 31 then 0 else 0.55\n    \
         return {cast_time = time, cooldown = 0, fire_delay = 0.2}\nend\n",
    );
    let files = [("tables/skills.toml", skills.as_str())];
    let extras = ArenaExtras {
        rules: &rules,
        files: &files,
        ..ArenaExtras::default()
    };
    let mut a = Arena::configured(1, false, false, false, None, extras).await;
    for (id, fire_at, fire_delay, cast_time, ticks) in cases {
        let case = format!("fire_at {fire_at}, fire_delay {fire_delay:?}");
        a.caster.skill_cast(request(id, None, None)).unwrap();
        let main = start(&mut a.caster, id).await;
        assert_eq!(main.cast_time, cast_time, "{case}");
        a.tick(ticks - 1).await;
        a.quiet_cast().await;
        a.tick(1).await;
        assert_eq!(fire(&mut a.caster, id).await.cast, main.cast, "{case}");
        effect(&mut a.caster, main.cast).await;
    }

    a.caster.skill_cast(request(2, None, None)).unwrap();
    let background = start(&mut a.caster, 2).await;
    a.tick(10).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(fire(&mut a.caster, 2).await.cast, background.cast);
    effect(&mut a.caster, background.cast).await;

    a.caster.skill_cast(request(31, None, None)).unwrap();
    let instant = fire(&mut a.caster, 31).await;
    effect(&mut a.caster, instant.cast).await;
    a.server.shutdown().await.unwrap();
}

/// A message of the automatic skill 34 that starts, fires or fails a cast.
fn automatic_cast(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::SkillCastStart(start) if start.skill == 34
    ) || matches!(message, ServerMessage::SkillFire(fire) if fire.skill == 34)
        || matches!(message, ServerMessage::SkillFailed(failed) if failed.skill == 34)
        || matches!(message, ServerMessage::SkillInterrupted(_))
}

/// The caster's next `SkillCastStart` of the automatic skill 34.
async fn automatic_start(a: &mut Arena) {
    world_message(&mut a.caster, |message| match message {
        ServerMessage::SkillCastStart(start) if start.skill == 34 => Some(()),
        _ => None,
    })
    .await;
}

/// The caster's next `SkillFire` of the automatic skill 34.
async fn automatic_fire(a: &mut Arena) -> SkillFire {
    world_message(&mut a.caster, |message| match message {
        ServerMessage::SkillFire(fire) if fire.skill == 34 => Some(fire),
        _ => None,
    })
    .await
}

/// Puts item 9005 (kind 77, which the arena's `skills.auto_attack` row lists) in the right hand.
async fn wield_automatic(a: &mut Arena) {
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
}

/// SKS-034, SKS-039 (Q-2390): with `skills.busy_through_action`, an automatic cast that falls due
/// in the pause after a manual cast's fire is not tried (no `SkillFailed { busy }`, no other
/// refusal) and starts on the first tick after the pause; its interval then counts from that
/// start. The automatic skill takes 0.5 s with a 0.2 s `fire_delay`: started with the
/// `AttackStart` on tick S it fires on S + 14, and the next falls due by the 1 s interval (cast
/// time + the 0.5 s gap) on S + 20. The instant manual skill 31, cast on S + 14, has a 1 s
/// `action_time`: its pause runs to S + 34, where the next automatic cast starts, and the one
/// after it on S + 54.
#[tokio::test]
async fn sks_034_039_q_2390_an_automatic_cast_due_in_a_manual_cast_s_pause_waits_for_its_end() {
    let _timed = Timed::start("sks_039_q_2390_automatic_pause");
    let rules = "rules.skill_timing = function(caster, skill)
    if skill.id == 34 then
        return {cast_time = 0.5, cooldown = 0, fire_delay = 0.2}
    end
    return {cast_time = skill.cast_time, cooldown = skill.cooldown,
            action_time = if skill.id == 31 then 1 else 0}
end
";
    let mut a = Arena::with_rules(1, false, false, false, rules, "busy_through_action = true").await;
    a.command(Command::MoveNpc(a.npc, [7.0, 0.0, 4.0])).await;
    wield_automatic(&mut a).await;
    a.caster.attack_start(a.npc).unwrap();
    automatic_start(&mut a).await;
    a.tick(14).await;
    let automatic = automatic_fire(&mut a).await;
    effect(&mut a.caster, automatic.cast).await;
    a.caster.skill_cast(request(31, None, None)).unwrap();
    let shot = fire(&mut a.caster, 31).await;
    effect(&mut a.caster, shot.cast).await;
    // The interval falls due on S + 20, inside the pause that runs to S + 34.
    a.tick(19).await;
    zone_barrier(&mut a.caster, a.npc, automatic_cast).await;
    a.tick(1).await;
    automatic_start(&mut a).await;
    a.tick(14).await;
    automatic_fire(&mut a).await;
    a.tick(5).await;
    zone_barrier(&mut a.caster, a.npc, automatic_cast).await;
    a.tick(1).await;
    automatic_start(&mut a).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-039, SKS-034 (Q-2435): the first automatic cast starts while the `AttackStart` is handled,
/// counted from that message's moment, and the later ones fall due at that moment + k × the
/// interval, each on the first tick at or after it, so no rounding adds up; an automatic cast's
/// own pause after fire (`busy_through_action`) never holds the next one. The skill's 1.35 s
/// cast time is read from its f32 column (1.350000024 s); with the 0.5 s gap the interval is
/// 1.85 s, which counts as 37 ticks, the storage error adding none. The shot's own action
/// (1.35 s + its 0.5 s `action_time`) is as long, so the interval stays (Q-2543). The
/// `AttackStart` arrives 17 ms into tick S: the first cast starts with it, before any tick, and
/// fires on S + 28 (the first boundary at or after 17 ms + 1.35 s); the next ones start on S + 38,
/// S + 75 and S + 112 (17 ms + k × 1.85 s), 37 ticks apart after the first, each on the tick
/// where the shot before it ends its pause after fire (S + 28 + 10, and so on).
#[tokio::test]
async fn sks_039_q_2435_automatic_casts_count_from_the_attack_start_without_drift() {
    let _timed = Timed::start("sks_039_q_2435_chain");
    let rules = "rules.skill_timing = function(caster, skill)
    return {cast_time = skill.cast_time, cooldown = skill.cooldown,
            action_time = if skill.id == 34 then 0.5 else 0}
end
";
    let skills = format!(
        "{}\n{}",
        include_str!("../../zone/skills_cast.toml").replace(
            "name = \"test.auto\"\n",
            "name = \"test.auto\"\ncast_time = 1.35\n"
        ),
        include_str!("../../zone/skills_effects.toml"),
    );
    let files = [("tables/skills.toml", skills.as_str())];
    let extras = ArenaExtras {
        rules,
        settings: "busy_through_action = true",
        files: &files,
        ..ArenaExtras::default()
    };
    let mut a = Arena::configured(1, false, false, false, None, extras).await;
    a.command(Command::MoveNpc(a.npc, [7.0, 0.0, 4.0])).await;
    wield_automatic(&mut a).await;
    a.command(Command::RequestOffset(std::time::Duration::from_millis(17)))
        .await;
    a.caster.attack_start(a.npc).unwrap();
    automatic_start(&mut a).await;
    zone_barrier(&mut a.caster, a.npc, automatic_cast).await;
    // The fire: on S + 28, not S + 27.
    a.tick(27).await;
    zone_barrier(&mut a.caster, a.npc, automatic_cast).await;
    a.tick(1).await;
    assert_eq!(automatic_fire(&mut a).await.target, Some(a.npc));
    let mut now = 28;
    for start in [38, 75, 112] {
        a.tick(start - 1 - now).await;
        zone_barrier(&mut a.caster, a.npc, automatic_cast).await;
        a.tick(1).await;
        automatic_start(&mut a).await;
        a.tick(27).await;
        automatic_fire(&mut a).await;
        now = start + 27;
    }
    a.server.shutdown().await.unwrap();
}

/// An arena whose automatic skill 34 takes 0.5 s (10 ticks) and, with `weapon`, needs a weapon,
/// with `settings` added to its skill settings; item 9005 is wielded and the NPC within range.
async fn timed_automatic_arena(row_extra: &str, settings: &str) -> Arena {
    let row = format!("name = \"test.auto\"\ncast_time = 0.5\n{row_extra}");
    let skills = format!(
        "{}\n{}",
        include_str!("../../zone/skills_cast.toml").replace("name = \"test.auto\"\n", &row),
        include_str!("../../zone/skills_effects.toml"),
    );
    let files = [("tables/skills.toml", skills.as_str())];
    let extras = ArenaExtras {
        settings,
        files: &files,
        ..ArenaExtras::default()
    };
    let mut a = Arena::configured(1, false, false, false, None, extras).await;
    a.command(Command::MoveNpc(a.npc, [7.0, 0.0, 4.0])).await;
    wield_automatic(&mut a).await;
    a
}

/// SKS-036 (Q-2436): the fire checks the weapon again unless `skills.weapon_at_fire` is false.
/// The automatic skill 34 needs a weapon; the one that let it start is put back in the bag
/// during its 0.5 s cast. By default the fire refuses it (`SkillFailed { weapon }`, then
/// `SkillInterrupted { failed }`); with `weapon_at_fire = false` it fires on its tick.
#[tokio::test]
async fn sks_036_q_2436_a_weapon_changed_during_the_cast_ends_it_only_with_weapon_at_fire() {
    let _timed = Timed::start("sks_036_q_2436_weapon");
    for at_fire in [true, false] {
        let settings = if at_fire { "" } else { "weapon_at_fire = false" };
        let mut a = timed_automatic_arena("weapon_any = true\n", settings).await;
        a.caster.attack_start(a.npc).unwrap();
        automatic_start(&mut a).await;
        a.caster
            .move_item(cs_bot::proto::ItemMove {
                seq: 81,
                from: Pos { area: 0, index: 0 },
                to: Pos { area: 1, index: 4 },
                serial: 14,
                count: 0,
            })
            .unwrap();
        item_ok(&mut a.caster, 81).await;
        a.tick(9).await;
        zone_barrier(&mut a.caster, a.npc, automatic_cast).await;
        a.tick(1).await;
        let outcome = world_message(&mut a.caster, |message| match message {
            ServerMessage::SkillFire(fire) if fire.skill == 34 => Some(None),
            ServerMessage::SkillFailed(failed) if failed.skill == 34 => Some(Some(failed.code)),
            _ => None,
        })
        .await;
        assert_eq!(
            outcome,
            at_fire.then_some(SkillCode::Weapon),
            "weapon_at_fire = {at_fire}"
        );
        if at_fire {
            let reason = world_message(&mut a.caster, |message| match message {
                ServerMessage::SkillInterrupted(value) => Some(value.reason),
                _ => None,
            })
            .await;
            assert_eq!(reason, SkillInterruptedReason::Failed);
        }
        a.server.shutdown().await.unwrap();
    }
}

/// SKS-039, SKS-035 (Q-2436): an automatic cast whose target dies or vanishes during its 0.5 s
/// cast is interrupted `target_lost` by default; with `skills.auto_attack_target_lost = fires` it
/// goes on and fires on its tick without a target entity, aimed where the target was, and its
/// landing hits nothing. Auto-attack ends with the target by default; under `fires` it ends on
/// the tick the shot (in flight at 2 m/s) lands, while a vanished target's selection clears at
/// once (Q-2446). A requested cast at a target that dies keeps
/// `target_lost` either way.
#[tokio::test]
async fn sks_039_q_2436_an_automatic_cast_at_a_lost_target_fires_only_with_target_lost_fires() {
    let _timed = Timed::start("sks_039_q_2436_target_lost");
    for fires in [false, true] {
        for killed in [true, false] {
            let settings = if fires {
                "auto_attack_target_lost = 'fires'"
            } else {
                ""
            };
            let mut a = timed_automatic_arena("flight_speed = 2\n", settings).await;
            let npc = a.npc;
            a.caster.attack_start(npc).unwrap();
            automatic_start(&mut a).await;
            a.tick(3).await;
            a.command(if killed {
                Command::Kill(npc)
            } else {
                Command::DespawnNpc(npc)
            })
            .await;
            // Auto-attack ends at once, or under `fires` only when the kept shot lands; a vanished
            // target's selection clears at once either way, a killed one's stays (Q-2446).
            let (selected, on) = selection(&a).await;
            assert_eq!(on, fires, "killed = {killed}");
            assert_eq!(selected, killed.then_some(npc), "killed = {killed}");
            let lost = |message: ServerMessage| match message {
                ServerMessage::SkillInterrupted(value) => Some(Err(value.reason)),
                ServerMessage::SkillFire(fire) if fire.skill == 34 => Some(Ok(fire)),
                _ => None,
            };
            if !fires {
                a.tick(1).await;
                let interrupted = world_message(&mut a.caster, lost).await.err();
                assert_eq!(
                    interrupted,
                    Some(SkillInterruptedReason::TargetLost),
                    "killed = {killed}"
                );
                a.tick(10).await;
                zone_barrier(&mut a.caster, a.passive, automatic_cast).await;
            } else {
                a.tick(6).await;
                zone_barrier(&mut a.caster, a.passive, automatic_cast).await;
                a.tick(1).await;
                let shot = world_message(&mut a.caster, lost).await.unwrap();
                // Aimed where the target stood (its ground height is the zone's).
                let aim = shot.point.unwrap();
                assert_eq!(shot.target, None, "killed = {killed}");
                assert!(
                    (aim[0] - 7.0).abs() < 1e-3 && (aim[2] - 4.0).abs() < 1e-3,
                    "{aim:?}"
                );
                // In flight it still holds auto-attack on; it ends on the landing's tick.
                let flight = (f64::from(shot.landing) * 20.0 - 1e-3).ceil() as u64;
                assert!(flight > 1, "{}", shot.landing);
                a.tick(flight - 1).await;
                assert_eq!(
                    selection(&a).await,
                    (killed.then_some(npc), true),
                    "killed = {killed}"
                );
                a.tick(1).await;
                assert_eq!(
                    selection(&a).await,
                    (killed.then_some(npc), false),
                    "killed = {killed}"
                );
                let landed = world_message(&mut a.caster, |message| match message {
                    ServerMessage::SkillEffect(effect) if effect.cast == shot.cast => Some(effect),
                    _ => None,
                })
                .await;
                assert!(landed.entries.is_empty() && !landed.blocked, "killed = {killed}");
            }
            a.server.shutdown().await.unwrap();
        }
    }
    // A requested cast keeps `target_lost` under `fires`.
    let mut a = timed_automatic_arena("", "auto_attack_target_lost = 'fires'").await;
    let npc = a.npc;
    a.caster.skill_cast(request(34, Some(npc), None)).unwrap();
    automatic_start(&mut a).await;
    a.tick(3).await;
    a.command(Command::Kill(npc)).await;
    a.tick(1).await;
    let outcome = world_message(&mut a.caster, |message| match message {
        ServerMessage::SkillInterrupted(value) => Some(Some(value.reason)),
        ServerMessage::SkillFire(fire) if fire.skill == 34 => Some(None),
        _ => None,
    })
    .await;
    assert_eq!(outcome, Some(SkillInterruptedReason::TargetLost));
    a.server.shutdown().await.unwrap();
}

/// Rules over the arena's: the `derive_stats` reach is 8 m with item 9005 worn (a long-reach
/// weapon) and 1 m with item 9004 worn (a short-reach one).
const WORN_REACH_RULES: &str = "
local derive = rules.derive_stats
rules.derive_stats = function(c)
    local stats = derive(c)
    for _, item in c.equipment do
        if item.id == 9005 then
            stats.attack_reach = 8
        elseif item.id == 9004 then
            stats.attack_reach = 1
        end
    end
    return stats
end
";

/// An arena whose skill 34 takes 0.5 s, needs a weapon, has a `reach` range (`range_scale` 1) and
/// strikes its target with a 5 hp spell, with `settings` added to its skill settings. Item 9004
/// is a weapon of kind 78, which no `skills.auto_attack` row lists; [`WORN_REACH_RULES`] give the
/// reach. The NPC (2.5 m body radius) stands 8 m away: in range with 9005 worn (8 + 2.5 m), out
/// of range with 9004 (1 + 2.5 m + the 1 m tolerance). `long` wields 9005, else 9004.
async fn worn_reach_arena(settings: &str, long: bool) -> Arena {
    worn_reach_arena_with(settings, long, "", &[]).await
}

/// [`worn_reach_arena`] with `extra_row` added to skill 34's row and `extra_files` to the package.
async fn worn_reach_arena_with(
    settings: &str,
    long: bool,
    extra_row: &str,
    extra_files: &[(&str, &str)],
) -> Arena {
    let row = format!(
        "name = \"test.auto\"\ncast_time = 0.5\nweapon_any = true\nrange_mode = \"reach\"\n{extra_row}"
    );
    let skills = format!(
        "{}\n{}",
        include_str!("../../zone/skills_cast.toml").replace("name = \"test.auto\"\n", &row),
        include_str!("../../zone/skills_effects.toml"),
    );
    let effects = format!(
        "{}\n{}\n[[row]]\nskill = 34\norder = 0\nkind = \"spell\"\nhit_mode = \"always\"\namount = -5\n",
        include_str!("../../zone/skills_cast_effects.toml"),
        include_str!("../../zone/skills_effects_rows.toml"),
    );
    let ground_item = "name = 'test.ground_item'\nuse_skill = 32\nuse_consume = 1\n";
    assert!(ITEMS.contains(ground_item));
    let items = ITEMS.replace(
        ground_item,
        "name = 'test.short_weapon'\ncategory = 'weapon'\nkind = 78\nslots = [0]\n",
    );
    let mut files = vec![
        ("tables/skills.toml", skills.as_str()),
        ("tables/skill_effects.toml", effects.as_str()),
        ("tables/items.toml", items.as_str()),
    ];
    files.extend_from_slice(extra_files);
    let extras = ArenaExtras {
        rules: WORN_REACH_RULES,
        settings,
        files: &files,
        ..ArenaExtras::default()
    };
    let mut a = Arena::configured(1, false, false, false, None, extras).await;
    a.command(Command::MoveNpc(a.npc, [14.0, 0.0, 4.0])).await;
    if long {
        wield_automatic(&mut a).await;
    } else {
        wear(&mut a, 82, 3, 13).await;
    }
    a
}

/// Moves the item with `serial` from bag index `from` to the right hand (`seq` answered `ok`).
async fn wear(a: &mut Arena, seq: u16, from: u16, serial: u64) {
    a.caster
        .move_item(cs_bot::proto::ItemMove {
            seq,
            from: Pos { area: 1, index: from },
            to: Pos { area: 0, index: 0 },
            serial,
            count: 0,
        })
        .unwrap();
    item_ok(&mut a.caster, seq).await;
}

/// Puts the long-reach item 9005 back in the bag and wears the short-reach item 9004.
async fn wear_short(a: &mut Arena) {
    a.caster
        .move_item(cs_bot::proto::ItemMove {
            seq: 81,
            from: Pos { area: 0, index: 0 },
            to: Pos { area: 1, index: 4 },
            serial: 14,
            count: 0,
        })
        .unwrap();
    item_ok(&mut a.caster, 81).await;
    wear(a, 82, 3, 13).await;
}

/// Skill 34's fire 0.5 s after its start, with item 9004 worn since just after the start: the
/// fire (`Ok`, after which its landing must strike the NPC) or the failure code, followed by
/// `SkillInterrupted { failed }`.
async fn fire_after_wearing_short(a: &mut Arena) -> Result<SkillFire, SkillCode> {
    wear_short(a).await;
    a.tick(9).await;
    zone_barrier(&mut a.caster, a.npc, automatic_cast).await;
    a.tick(1).await;
    let outcome = world_message(&mut a.caster, |message| match message {
        ServerMessage::SkillFire(fire) if fire.skill == 34 => Some(Ok(fire)),
        ServerMessage::SkillFailed(failed) if failed.skill == 34 => Some(Err(failed.code)),
        _ => None,
    })
    .await;
    match &outcome {
        Ok(shot) => {
            let npc = a.npc;
            let landed = world_message(&mut a.caster, |message| match message {
                ServerMessage::SkillEffect(effect) if effect.cast == shot.cast => Some(effect),
                ServerMessage::SkillFailed(failed) => panic!("unexpected {failed:?}"),
                _ => None,
            })
            .await;
            assert!(
                landed.entries.len() == 1 && landed.entries[0].target == npc && landed.entries[0].hp < 0,
                "{landed:?}"
            );
        }
        Err(_) => {
            let reason = world_message(&mut a.caster, |message| match message {
                ServerMessage::SkillInterrupted(value) => Some(value.reason),
                _ => None,
            })
            .await;
            assert_eq!(reason, SkillInterruptedReason::Failed);
        }
    }
    outcome
}

/// SKS-036 (Q-2453): with `skills.weapon_at_fire = false` a `reach` range at fire is the reach of
/// the weapon worn when the cast began. Skill 34 (`range_mode = reach`) is cast with the 8 m
/// weapon at the NPC 8 m away, and the 1 m weapon is worn during its 0.5 s cast: it fires on its
/// tick and its spell strikes the NPC, with no `SkillFailed`. With the default
/// `weapon_at_fire = true` the fire checks again with the weapon worn now: the weapon check passes
/// (the short one is a weapon too) and the range, 1 m, refuses it `too_far`, then
/// `SkillInterrupted { failed }`.
#[tokio::test]
async fn sks_036_q_2453_a_reach_range_at_fire_is_the_reach_when_the_cast_began_without_weapon_at_fire() {
    let _timed = Timed::start("sks_036_q_2453_reach");
    for at_fire in [false, true] {
        let settings = if at_fire { "" } else { "weapon_at_fire = false" };
        let mut a = worn_reach_arena(settings, true).await;
        let npc = a.npc;
        a.caster.skill_cast(request(34, Some(npc), None)).unwrap();
        let started = start(&mut a.caster, 34).await;
        let outcome = fire_after_wearing_short(&mut a).await;
        match outcome {
            Ok(shot) => {
                assert!(!at_fire);
                assert_eq!((shot.cast, shot.target), (started.cast, Some(npc)));
            }
            Err(code) => assert_eq!((at_fire, code), (true, SkillCode::TooFar)),
        }
        a.server.shutdown().await.unwrap();
    }
}

/// T-SKS-17 (SKS-038, Q-2715): a straight shot's projectile keeps the reach its fire was checked with. Skill 34
/// made a straight shot (motion `point`, 4 m/s, drawing projectile effect 1) is cast with the 8 m weapon at the NPC
/// 8 m away under `weapon_at_fire = false`; during its 0.5 s cast the weapon is changed for the 1 m one, or taken off.
/// The shot fires, and lands on the NPC: by the client's report as the flight reaches it, and without one by the
/// server's decision `skills.straight_wait` after the landing.
#[tokio::test]
async fn t_sks_17_q_2715_a_straight_shot_keeps_the_reach_of_its_fire_when_the_weapon_changes() {
    let _timed = Timed::start("t_sks_17_q_2715_reach");
    for changed in [true, false] {
        for reported in [true, false] {
            let settings = "weapon_at_fire = false\nstraight_shots = true\nground_hit_radius = 0.5";
            let straight = "flight_speed = 4\nprojectile_motion = \"point\"\nprojectile_effect = 1\n";
            let files = [("tables/effects.toml", "[[row]]\nid = 1\n")];
            let mut a = worn_reach_arena_with(settings, true, straight, &files).await;
            let npc = a.npc;
            a.caster.skill_cast(request(34, Some(npc), None)).unwrap();
            start(&mut a.caster, 34).await;
            if changed {
                wear_short(&mut a).await;
            } else {
                a.caster
                    .move_item(cs_bot::proto::ItemMove {
                        seq: 81,
                        from: Pos { area: 0, index: 0 },
                        to: Pos { area: 1, index: 4 },
                        serial: 14,
                        count: 0,
                    })
                    .unwrap();
                item_ok(&mut a.caster, 81).await;
            }
            a.tick(9).await;
            zone_barrier(&mut a.caster, npc, automatic_cast).await;
            a.tick(1).await;
            let shot = world_message(&mut a.caster, |message| match message {
                ServerMessage::SkillFire(fire) if fire.skill == 34 => Some(fire),
                ServerMessage::SkillFailed(failed) if failed.skill == 34 => panic!("unexpected {failed:?}"),
                _ => None,
            })
            .await;
            // 8 m at 4 m/s: the flight reaches the NPC's body after about 1.4 s.
            a.tick(30).await;
            if reported {
                a.caster
                    .projectile_hit(cs_bot::proto::ProjectileHit {
                        cast: shot.cast,
                        target: Some(npc),
                        point: [14.0, 0.0, 4.0],
                        projectile: 0,
                    })
                    .unwrap();
            }
            a.tick(40).await;
            let landed = world_message(&mut a.caster, |message| match message {
                ServerMessage::SkillEffect(effect) if effect.cast == shot.cast => Some(effect),
                _ => None,
            })
            .await;
            assert!(
                !landed.blocked
                    && landed.entries.len() == 1
                    && landed.entries[0].target == npc
                    && landed.entries[0].hp < 0,
                "changed {changed}, reported {reported}: {landed:?}"
            );
            a.server.shutdown().await.unwrap();
        }
    }
}

/// SKS-031, SKS-036 (Q-2453): the reach kept for the fire is the one at the start, so a cast
/// begun with the 1 m weapon at the NPC 8 m away is refused `too_far` at its request, under
/// `weapon_at_fire = false` as by default, and starts nothing.
#[tokio::test]
async fn sks_031_q_2453_a_reach_range_out_of_reach_at_the_start_is_refused_without_weapon_at_fire() {
    let _timed = Timed::start("sks_031_q_2453_short");
    let mut a = worn_reach_arena("weapon_at_fire = false", false).await;
    let npc = a.npc;
    a.caster.skill_cast(request(34, Some(npc), None)).unwrap();
    let refusal = failed(&mut a.caster, SkillCode::TooFar).await;
    assert_eq!((refusal.seq, refusal.cast), (Some(34), None));
    a.tick(10).await;
    zone_barrier(&mut a.caster, npc, automatic_cast).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-039, SKS-036 (Q-2453): an automatic shot is a cast of its own that begins at its start. The
/// one `AttackStart` starts with the 8 m weapon at the NPC 8 m away fires with the 1 m weapon
/// worn during its draw under `weapon_at_fire = false`, and its spell strikes the NPC; by default
/// its fire is refused `too_far`, then `SkillInterrupted { failed }`.
#[tokio::test]
async fn sks_039_q_2453_an_automatic_shot_fires_with_the_reach_of_its_start_without_weapon_at_fire() {
    let _timed = Timed::start("sks_039_q_2453_shot");
    for at_fire in [false, true] {
        let settings = if at_fire { "" } else { "weapon_at_fire = false" };
        let mut a = worn_reach_arena(settings, true).await;
        let npc = a.npc;
        a.caster.attack_start(npc).unwrap();
        automatic_start(&mut a).await;
        let outcome = fire_after_wearing_short(&mut a).await;
        match outcome {
            Ok(shot) => {
                assert!(!at_fire);
                assert_eq!(shot.target, Some(npc));
            }
            Err(code) => assert_eq!((at_fire, code), (true, SkillCode::TooFar)),
        }
        a.server.shutdown().await.unwrap();
    }
}

/// SKS-033, SKS-039 (Q-2440): an automatic cast's start, which no message carried, has no range
/// tolerance; its fire keeps it, as a requested cast's start does. Skill 34 reaches 5 m + the
/// target's 2.5 m body radius (+ 1 m tolerance). At 8 m a requested cast of it starts and fires,
/// but the automatic attempt at `AttackStart` (under `auto_attack_on_fail = continue`, so the
/// reach test leaves it to the cast) fails `too_far`, and so does the next, an interval (1 s)
/// later. At 7 m one starts; moved back to 8 m during its cast, it still fires.
#[tokio::test]
async fn sks_033_039_q_2440_an_automatic_cast_starts_in_range_without_the_tolerance() {
    let _timed = Timed::start("sks_039_q_2440_range");
    let mut a = timed_automatic_arena("", "auto_attack_on_fail = 'continue'").await;
    let npc = a.npc;
    a.command(Command::MoveNpc(npc, [14.0, 0.0, 4.0])).await;
    a.caster.skill_cast(request(34, Some(npc), None)).unwrap();
    let requested = start(&mut a.caster, 34).await;
    a.tick(10).await;
    let shot = fire(&mut a.caster, 34).await;
    assert_eq!((shot.cast, shot.target), (requested.cast, Some(npc)));
    effect(&mut a.caster, shot.cast).await;
    a.caster.attack_start(npc).unwrap();
    let refused = failed(&mut a.caster, SkillCode::TooFar).await;
    assert_eq!((refused.skill, refused.seq), (34, None));
    a.tick(19).await;
    zone_barrier(&mut a.caster, a.npc, automatic_cast).await;
    a.tick(1).await;
    assert_eq!(failed(&mut a.caster, SkillCode::TooFar).await.skill, 34);
    a.command(Command::MoveNpc(npc, [13.0, 0.0, 4.0])).await;
    a.tick(19).await;
    zone_barrier(&mut a.caster, a.npc, automatic_cast).await;
    a.tick(1).await;
    automatic_start(&mut a).await;
    a.command(Command::MoveNpc(npc, [14.0, 0.0, 4.0])).await;
    a.tick(10).await;
    assert_eq!(automatic_fire(&mut a).await.target, Some(npc));
    a.server.shutdown().await.unwrap();
}

/// SKS-039 (Q-2441): an `AttackStop` ends no automatic cast that is already casting, and the
/// interval runs on through it. The 0.5 s automatic cast starts with `AttackStart` (tick S); an
/// `AttackStop` 3 ticks later leaves it to fire at S + 10; an `AttackStart` then does not cast at
/// once: the next falls due at S + 20 (1 s), as if there had been no stop.
#[tokio::test]
async fn sks_039_q_2441_attack_stop_ends_no_automatic_cast_and_keeps_the_interval() {
    let _timed = Timed::start("sks_039_q_2441_stop");
    let mut a = timed_automatic_arena("", "").await;
    let npc = a.npc;
    a.caster.attack_start(npc).unwrap();
    automatic_start(&mut a).await;
    a.tick(3).await;
    a.caster.attack_stop().unwrap();
    a.tick(6).await;
    zone_barrier(&mut a.caster, a.npc, automatic_cast).await;
    a.tick(1).await;
    assert_eq!(automatic_fire(&mut a).await.target, Some(npc));
    a.caster.attack_start(npc).unwrap();
    zone_barrier(&mut a.caster, a.npc, automatic_cast).await;
    a.tick(9).await;
    zone_barrier(&mut a.caster, a.npc, automatic_cast).await;
    a.tick(1).await;
    automatic_start(&mut a).await;
    a.server.shutdown().await.unwrap();
}

/// The caster's selection and whether it auto-attacks, as the zone holds them.
async fn selection(a: &Arena) -> (Option<EntityId>, bool) {
    match a.command(Command::Inspect(a.owner)).await {
        Reply::Player {
            selected, attacking, ..
        } => (selected, attacking),
        other => panic!("{other:?}"),
    }
}

/// SKS-034 (Q-2367): a requested cast counts its time from its arrival, not from the tick
/// boundary before it. A 0.75 s main cast arriving 17 ms into a tick fires on the 16th tick (the
/// first at or after arrival + 0.75 s), never on the 15th; one arriving on the boundary fires on
/// exactly the 15th; a background cast follows the same rule. A cancel, or a move report that
/// ends the cast, handled before the fire tick's casts wins: no fire.
#[tokio::test]
async fn sks_034_q_2367_a_cast_never_fires_before_its_time_after_arrival() {
    let _timed = Timed::start("sks_034_q_2367");
    let skills = format!(
        "{}\n{}\n[[row]]\nid = 296\nname = \"test.measured_background\"\naim = \"self\"\n\
         affects = \"self\"\ncast_time = 0.75\ncast_slot = \"background\"\n\
         [[row]]\nid = 297\nname = \"test.measured\"\naim = \"self\"\naffects = \"self\"\n\
         cast_time = 0.75\n",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let files = [("tables/skills.toml", skills.as_str())];
    let extras = ArenaExtras {
        files: &files,
        ..ArenaExtras::default()
    };
    let mut a = Arena::configured(1, false, false, false, None, extras).await;
    let late = std::time::Duration::from_millis(17);

    // Mid-tick: 17 ms + 0.75 s is past the 15th boundary.
    a.command(Command::RequestOffset(late)).await;
    a.caster.skill_cast(request(297, None, None)).unwrap();
    let main = start(&mut a.caster, 297).await;
    assert_eq!(main.cast_time, 0.75);
    a.tick(15).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(fire(&mut a.caster, 297).await.cast, main.cast);
    effect(&mut a.caster, main.cast).await;

    // On the boundary (the offset ends with the tick): exactly 15 ticks.
    a.caster.skill_cast(request(297, None, None)).unwrap();
    let main = start(&mut a.caster, 297).await;
    a.tick(14).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(fire(&mut a.caster, 297).await.cast, main.cast);
    effect(&mut a.caster, main.cast).await;

    // A background cast follows the same rule.
    a.command(Command::RequestOffset(late)).await;
    a.caster.skill_cast(request(296, None, None)).unwrap();
    let background = start(&mut a.caster, 296).await;
    a.tick(15).await;
    a.quiet_cast().await;
    a.tick(1).await;
    assert_eq!(fire(&mut a.caster, 296).await.cast, background.cast);
    effect(&mut a.caster, background.cast).await;

    // A cancel handled after the 15th tick, before the fire tick, wins.
    a.command(Command::RequestOffset(late)).await;
    a.caster.skill_cast(request(297, None, None)).unwrap();
    let cancelled = start(&mut a.caster, 297).await;
    a.tick(15).await;
    a.quiet_cast().await;
    a.caster.skill_cancel().unwrap();
    interrupted(&mut a.caster, cancelled.cast, SkillInterruptedReason::Cancelled).await;
    a.tick(1).await;
    a.quiet_cast().await;

    // A move report waiting for the fire tick is applied before that tick's casts: it wins.
    a.command(Command::RequestOffset(late)).await;
    a.caster.skill_cast(request(297, None, None)).unwrap();
    let moved = start(&mut a.caster, 297).await;
    a.tick(15).await;
    a.quiet_cast().await;
    a.caster.move_input(walk(ORIGIN, 1, MoveMode::Run)).unwrap();
    a.quiet_cast().await;
    a.tick(1).await;
    interrupted(&mut a.caster, moved.cast, SkillInterruptedReason::Moved).await;
    a.tick(1).await;
    a.quiet_cast().await;
    a.server.shutdown().await.unwrap();
}

/// SKS-038, SKC-052 (Q-2373): an instant requested cast fires when the zone handles its request,
/// and its landing counts from that moment. Skill 6 flies 4 m at 4 m/s (1 s, 20 ticks): fired
/// 17 ms into a tick it lands on the 21st boundary (the first at or after fire + 1 s), never on
/// the 20th, and `SkillFire.landing` is the time from the fire to that boundary (1.033 s); fired
/// on the boundary it lands on exactly the 20th, `landing` 1 s. A timed cast fires in a tick, on
/// its boundary, so its landing is unchanged: arriving 17 ms in, the 0.5 s cast fires on the 11th
/// tick (Q-2367) and lands 20 ticks later.
#[tokio::test]
async fn sks_038_q_2373_an_instant_flight_lands_no_earlier_than_its_time_after_the_fire() {
    let _timed = Timed::start("sks_038_q_2373");
    let skills = format!(
        "{}\n{}\n[[row]]\nid = 298\nname = \"test.timed_flight\"\naim = \"target\"\n\
         affects = \"enemies\"\nrange_mode = \"unlimited\"\nflight_speed = 4\ncast_time = 0.5\n",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let files = [("tables/skills.toml", skills.as_str())];
    let extras = ArenaExtras {
        files: &files,
        ..ArenaExtras::default()
    };
    let mut a = Arena::configured(1, false, false, false, None, extras).await;
    let late = std::time::Duration::from_millis(17);
    let npc = a.npc;

    // Mid-tick: fire 17 ms in, landing past the 20th boundary.
    a.command(Command::RequestOffset(late)).await;
    a.caster.skill_cast(request(6, Some(npc), None)).unwrap();
    let shot = fire(&mut a.caster, 6).await;
    assert!(
        shot.landing >= 1.0 && (shot.landing - 1.033).abs() < 1e-4,
        "{}",
        shot.landing
    );
    a.tick(20).await;
    a.quiet_cast().await;
    a.tick(1).await;
    effect(&mut a.caster, shot.cast).await;

    // On the boundary (the offset ends with the tick): exactly 20 ticks.
    a.caster.skill_cast(request(6, Some(npc), None)).unwrap();
    let shot = fire(&mut a.caster, 6).await;
    assert_eq!(shot.landing, 1.0);
    a.tick(19).await;
    a.quiet_cast().await;
    a.tick(1).await;
    effect(&mut a.caster, shot.cast).await;

    // A timed cast fires on a boundary: its flight counts from there.
    a.command(Command::RequestOffset(late)).await;
    a.caster.skill_cast(request(298, Some(npc), None)).unwrap();
    let timed = start(&mut a.caster, 298).await;
    a.tick(10).await;
    a.quiet_cast().await;
    a.tick(1).await;
    let shot = fire(&mut a.caster, 298).await;
    assert_eq!((shot.cast, shot.landing), (timed.cast, 1.0));
    a.tick(19).await;
    a.quiet_cast().await;
    a.tick(1).await;
    effect(&mut a.caster, shot.cast).await;
    a.server.shutdown().await.unwrap();
}

fn own_strike(owner: EntityId) -> impl Fn(&ServerMessage) -> bool {
    move |message| matches!(message, ServerMessage::AttackResult(hit) if hit.attacker == owner)
}

async fn strike(a: &mut Arena) {
    let owner = a.owner;
    world_message(&mut a.caster, |message| match message {
        ServerMessage::AttackResult(hit) if hit.attacker == owner => Some(()),
        _ => None,
    })
    .await;
}

/// SKS-034, SKC-052 (Q-2373): with `skills.busy_through_action` and a rule `action_time` of 1 s,
/// the pause of basic strikes after an instant main cast counts from the fire's own moment: fired
/// 17 ms into a tick, swings resume on the 21st boundary (the first at or after fire + 1 s), not
/// the 20th; fired on the boundary, on exactly the 20th. The server's pause holds only basic
/// strikes (a cast request is not refused by it, SKS-034), so the swings show where it ends.
#[tokio::test]
async fn sks_034_q_2373_the_pause_after_an_instant_fire_counts_from_the_fire() {
    let _timed = Timed::start("sks_034_q_2373");
    let rules = "rules.skill_timing = function(caster, skill)
    return {cast_time = skill.cast_time, cooldown = skill.cooldown,
            action_time = if skill.id == 31 then 1 else 0}
end
";
    let mut a = Arena::with_rules(1, false, false, false, rules, "busy_through_action = true").await;
    let late = std::time::Duration::from_millis(17);
    a.command(Command::MoveNpc(a.npc, [7.0, 0.0, 4.0])).await;
    // The first strike falls while the `AttackStart` is handled (WLD-080, Q-2553).
    a.caster.attack_start(a.npc).unwrap();
    strike(&mut a).await;

    // Mid-tick: 17 ms + 1 s is past the 20th boundary; the 0.25 s interval passes long before.
    a.command(Command::RequestOffset(late)).await;
    a.caster.skill_cast(request(31, None, None)).unwrap();
    let shot = fire(&mut a.caster, 31).await;
    effect(&mut a.caster, shot.cast).await;
    a.tick(20).await;
    zone_barrier(&mut a.caster, a.npc, own_strike(a.owner)).await;
    a.tick(1).await;
    strike(&mut a).await;

    // On the boundary: exactly 20 ticks.
    a.caster.skill_cast(request(31, None, None)).unwrap();
    let shot = fire(&mut a.caster, 31).await;
    effect(&mut a.caster, shot.cast).await;
    a.tick(19).await;
    zone_barrier(&mut a.caster, a.npc, own_strike(a.owner)).await;
    a.tick(1).await;
    strike(&mut a).await;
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

[[row]]
id = 904
name = "test.flagged_zero_ticks"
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

[[row]]
skill = 904
order = 0
kind = "over_time"
hit_mode = "always"
status = 21
total = -1
duration = 10
interval = 1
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
/// over-time tick do, but not its tick that changes nothing; a flagged strike skill does. With
/// `cast_keep` 100 none of them interrupts.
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

    // A flagged skill's tick that changes nothing (-1 over ten ticks) is no hit.
    hit_caster(&mut a, 904).await;
    let cast = own_start(&mut a, 9).await;
    a.tick(20).await;
    assert_eq!(interruptions(&mut a, cast).await, [], "a flagged tick of 0");
    a.caster.skill_cancel().unwrap();
    assert_eq!(
        interruptions(&mut a, cast).await,
        [SkillInterruptedReason::Cancelled]
    );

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

/// SKS-035 `hit` under the default `skills.interrupt_on` (`hp_loss`, Q-1605), on synthetic rows
/// with `cast_keep` 0: a skill hit rolls the interruption by the hp it takes, whatever its flags.
/// A flagged strike skill whose `skill_damage` gives 0 hp does not interrupt; an unflagged 15 hp
/// spell does (`SkillInterrupted { hit }`).
#[tokio::test]
async fn sks_035_q_1605_by_default_a_skill_hit_rolls_the_interruption_by_its_hp_loss() {
    let _timed = Timed::start("sks_035_hp_loss");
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
rules.skill_damage = function(caster, target, skill)
    local hp = if skill.id == 903 then 0 else 15
    return { hp = hp, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0 }
end
"#,
            files: &[
                ("tables/skills.toml", &skills),
                ("tables/skill_effects.toml", &effects),
            ],
            ..ArenaExtras::default()
        },
    )
    .await;
    // `cast_keep` 0 (skill 9).
    let cast = own_start(&mut a, 9).await;
    let strike = hit_caster(&mut a, 903).await;
    assert_eq!(strike.entries[0].hp, 0);
    assert_eq!(interruptions(&mut a, cast).await, [], "a strike skill of 0 hp");
    let spell = hit_caster(&mut a, 901).await;
    assert_eq!(
        (spell.entries[0].result, spell.entries[0].hp),
        (SkillHitResult::Hit, -15)
    );
    assert_eq!(interruptions(&mut a, cast).await, [Hit], "a spell of 15 hp");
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

/// SKS-031: a sitting player who casts stands up: the server clears `sitting`, and only it, and
/// broadcasts `EntityState` as the cast begins.
#[tokio::test]
async fn sks_031_a_sitting_caster_stands_up_to_cast() {
    let _timed = Timed::start("sks_031_sitting");
    let mut a = Arena::start(1, false, false).await;
    let owner = a.owner;
    let state_of = |message: ServerMessage| match message {
        ServerMessage::EntityState(state) if state.id == owner => Some(state.state),
        _ => None,
    };
    a.caster
        .send(ClientMessage::Posture(cs_bot::proto::Posture { sitting: true }))
        .unwrap();
    let sitting = world_message(&mut a.observer, state_of).await;
    assert_ne!(sitting & cs_bot::proto::entity_state_bits::SITTING, 0);
    a.caster.skill_cast(request(33, None, None)).unwrap();
    start(&mut a.caster, 33).await;
    let standing = world_message(&mut a.observer, state_of).await;
    assert_eq!(standing, sitting & !cs_bot::proto::entity_state_bits::SITTING);
    a.server.shutdown().await.unwrap();
}

/// SKS-039 (Q-1293): under `skills.auto_attack_on_fail = stop` only a failed automatic cast
/// ends auto-attack: a manual cast refused (`unknown`) while auto-attack is on leaves it on, and
/// the automatic skill casts again at its next interval.
#[tokio::test]
async fn sks_039_q_1293_a_refused_manual_cast_keeps_auto_attack_on() {
    let _timed = Timed::start("sks_039_manual_fail");
    let settings = "auto_attack_on_fail = 'stop'";
    let mut a = Arena::with_rules(1, false, false, false, "", settings).await;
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
    a.caster.attack_start(a.npc).unwrap();
    // SKS-039 (Q-2435): the first automatic cast starts while the `AttackStart` is handled.
    let automatic = |message: ServerMessage| match message {
        ServerMessage::SkillFire(fire) if fire.skill == 34 => Some(fire.target),
        _ => None,
    };
    assert_eq!(world_message(&mut a.caster, automatic).await, Some(a.npc));
    a.caster.skill_cast(request(9_999, None, None)).unwrap();
    let refused = world_message(&mut a.caster, |message| match message {
        ServerMessage::SkillFailed(failed) => Some(failed),
        _ => None,
    })
    .await;
    assert_eq!((refused.skill, refused.code), (9_999, SkillCode::Unknown));
    a.tick(10).await;
    assert_eq!(world_message(&mut a.caster, automatic).await, Some(a.npc));
    a.server.shutdown().await.unwrap();
}

/// SKS-036: the costs `skill_cost` gives are taken at fire. A positive hp cost lowers the
/// caster's hp, and observers get `EntityState` with the new hp percent; an item with an
/// `item_count` of 0 consumes nothing, so no `InventoryUpdate` is sent; a zero hp cost passes
/// at 0 hp and leaves a dead caster's hp at 0.
#[tokio::test]
async fn sks_036_an_hp_cost_is_taken_and_shown_and_a_zero_item_count_takes_nothing() {
    let _timed = Timed::start("sks_036_costs");
    let rules = "rules.skill_cost = function(caster, skill)
    if skill.id == 31 then return {mp = 0, hp = 10, item_count = 1} end
    if skill.id == 30 then return {mp = 0, hp = 0, item = 9001, item_count = 0} end
    if skill.id == 22 then return {mp = 1, hp = 0, item_count = 1} end
    return {mp = 0, hp = 0, item_count = 1}
end
";
    let mut a = Arena::with_rules(1, true, false, false, rules, "").await;
    let owner = a.owner;
    land(&mut a.caster, 31, None, None).await;
    let Reply::PlayerVitals { hp, .. } = a.command(Command::PlayerVitals(owner)).await else {
        unreachable!()
    };
    assert_eq!(hp, 90);
    let shown = world_message(&mut a.observer, |message| match message {
        ServerMessage::EntityState(state) if state.id == owner && state.hp_pct != 100 => Some(state.hp_pct),
        _ => None,
    })
    .await;
    assert_eq!(shown, 90);

    land(&mut a.caster, 30, None, None).await;
    session_barrier(&mut a.caster, |message| {
        matches!(message, ServerMessage::InventoryUpdate(_))
    })
    .await;

    // A zero hp cost passes at 0 hp and leaves a dead caster at 0: item 9003 casts the
    // `usable_dead` skill 22, whose rule cost here is 1 mp and no hp.
    a.command(Command::Kill(owner)).await;
    a.caster.use_item(use_item(2, 12, None)).unwrap();
    let shot = fire(&mut a.caster, 22).await;
    effect(&mut a.caster, shot.cast).await;
    item_ok(&mut a.caster, 2).await;
    let Reply::PlayerVitals { hp, mp, .. } = a.command(Command::PlayerVitals(owner)).await else {
        unreachable!()
    };
    assert_eq!((hp, mp), (0, 49));
    a.server.shutdown().await.unwrap();
}

/// SKS-036 (Q-2184): the caster's own vitals update carrying a cast's cost (`SelfStats` with the
/// lowered mp) comes after the cast's `SkillFire`, never before it.
#[tokio::test]
async fn sks_036_q_2184_the_cost_vitals_update_follows_skill_fire() {
    let _timed = Timed::start("sks_036_q_2184");
    let rules = "rules.skill_cost = function(caster, skill)
    if skill.id == 31 then return {mp = 5, hp = 0, item_count = 1} end
    return {mp = 0, hp = 0, item_count = 1}
end
";
    let mut a = Arena::with_rules(1, true, false, false, rules, "").await;
    let owner = a.owner;
    let Reply::PlayerVitals { mp, .. } = a.command(Command::PlayerVitals(owner)).await else {
        unreachable!()
    };
    let paid = mp - 5;
    a.caster.skill_cast(request(31, None, None)).unwrap();
    let order = timeout(WATCHDOG, async {
        let mut order = Vec::new();
        while order.len() < 2 {
            match a.caster.recv().await.unwrap() {
                ServerMessage::SkillFire(fire) if fire.skill == 31 => order.push("fire"),
                ServerMessage::SelfStats(stats) if stats.mp == paid => order.push("cost"),
                _ => {}
            }
        }
        order
    })
    .await
    .unwrap();
    assert_eq!(order, ["fire", "cost"]);
    a.server.shutdown().await.unwrap();
}

/// SKS-035 (`moved`): with `cancel_on_move` an accepted `MoveInput` whose mode is not `stop`, or
/// a `stop` more than `skills.move_tolerance` (0.5 m here) from where the cast started, interrupts
/// the main cast; a `stop` within it, or exactly at it, does not; without `cancel_on_move`
/// running does not.
#[tokio::test]
async fn sks_035_moving_interrupts_only_cancel_on_move_casts_beyond_the_tolerance() {
    let _timed = Timed::start("sks_035_moved");
    let skills = format!(
        "{}\n{}\n[[row]]\nid = 298\nname = \"test.steady\"\naim = \"self\"\naffects = \"self\"\n\
         cast_time = 2\ncancel_on_move = false\n",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let files = [("tables/skills.toml", skills.as_str())];
    let extras = ArenaExtras {
        files: &files,
        settings: "move_tolerance = 0.5",
        ..ArenaExtras::default()
    };
    let mut a = Arena::configured(1, false, false, false, None, extras).await;
    let steady = |a: &mut Arena, seq, position, mode| {
        a.caster.move_input(walk(position, seq, mode)).unwrap();
    };

    a.caster.skill_cast(request(298, None, None)).unwrap();
    let running = start(&mut a.caster, 298).await;
    steady(&mut a, 1, [6.5, 0.0, 4.0], MoveMode::Run);
    a.quiet_cast().await;
    a.tick(1).await;
    a.quiet_cast().await;
    a.caster.skill_cancel().unwrap();
    interrupted(&mut a.caster, running.cast, SkillInterruptedReason::Cancelled).await;

    a.caster.skill_cast(request(9, Some(a.npc), None)).unwrap();
    let still = start(&mut a.caster, 9).await;
    steady(&mut a, 2, [6.5, 0.0, 4.0], MoveMode::Stop);
    a.quiet_cast().await;
    a.tick(1).await;
    a.quiet_cast().await;
    steady(&mut a, 3, [7.0, 0.0, 4.0], MoveMode::Stop);
    a.quiet_cast().await;
    a.tick(1).await;
    a.quiet_cast().await;
    steady(&mut a, 4, [7.25, 0.0, 4.0], MoveMode::Stop);
    a.quiet_cast().await;
    a.tick(1).await;
    interrupted(&mut a.caster, still.cast, SkillInterruptedReason::Moved).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-035 (`target_lost`): a main cast is interrupted when its target leaves the caster's
/// interest area; another NPC's despawn leaves a cast at a different target alone, while the
/// target's own despawn ends it.
#[tokio::test]
async fn sks_035_a_target_leaving_interest_or_despawning_ends_only_its_casts() {
    let _timed = Timed::start("sks_035_target_lost");
    let mut a = Arena::start(1, false, false).await;
    let npc = a.npc;
    a.caster.skill_cast(request(9, Some(npc), None)).unwrap();
    let left = start(&mut a.caster, 9).await;
    a.command(Command::MoveNpc(npc, [22.0, 0.0, 4.0])).await;
    a.tick(1).await;
    interrupted(&mut a.caster, left.cast, SkillInterruptedReason::TargetLost).await;
    a.command(Command::MoveNpc(npc, GROUND)).await;
    a.tick(1).await;
    a.quiet_cast().await;

    a.caster.skill_cast(request(9, Some(npc), None)).unwrap();
    let kept = start(&mut a.caster, 9).await;
    a.command(Command::DespawnNpc(a.passive)).await;
    a.quiet_cast().await;
    a.command(Command::DespawnNpc(npc)).await;
    interrupted(&mut a.caster, kept.cast, SkillInterruptedReason::TargetLost).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-035 (`silenced`) and SKS-058: silence interrupts a main cast when it starts during the
/// cast; a `usable_silenced` cast begun while silenced is not interrupted by the silence it
/// began under.
#[tokio::test]
async fn sks_035_058_a_cast_begun_while_silenced_is_not_interrupted_by_that_silence() {
    let _timed = Timed::start("sks_035_silenced_start");
    let skills = format!(
        "{}\n{}\n[[row]]\nid = 297\nname = \"test.silenced_timed\"\naim = \"self\"\n\
         affects = \"self\"\ncast_time = 2\nflags = [\"usable_silenced\"]\n",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let files = [("tables/skills.toml", skills.as_str())];
    let extras = ArenaExtras {
        files: &files,
        ..ArenaExtras::default()
    };
    let mut a = Arena::configured(1, false, false, false, None, extras).await;
    let silence = land(&mut a.observer, 109, Some(a.owner), None).await;
    assert_eq!(silence.entries[0].result, SkillHitResult::Hit);
    assert_eq!(fire(&mut a.caster, 109).await.cast, silence.cast);
    effect(&mut a.caster, silence.cast).await;
    assert_eq!(status_update(&mut a.caster).await.set[0].status, 9);
    a.caster.skill_cast(request(297, None, None)).unwrap();
    let cast = start(&mut a.caster, 297).await;
    a.tick(1).await;
    a.quiet_cast().await;
    a.caster.skill_cancel().unwrap();
    interrupted(&mut a.caster, cast.cast, SkillInterruptedReason::Cancelled).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-039: the automatic skill's interval is (cast time + `skills.auto_attack_gap`) ÷ the
/// caster's `attack_speed` factor: with a 150 % attack speed status the 0.5 s gap becomes about
/// 0.33 s, so the next automatic cast comes within 8 ticks (20 Hz) instead of 10.
#[tokio::test]
async fn sks_039_the_automatic_interval_divides_by_the_attack_speed() {
    let _timed = Timed::start("sks_039_attack_speed");
    let extras = ArenaExtras {
        speed_mods: true,
        ..ArenaExtras::default()
    };
    let mut a = Arena::configured(1, false, false, false, None, extras).await;
    let owner = a.owner;
    own_status(&mut a.caster, 104, owner).await;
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
    a.caster.attack_start(a.npc).unwrap();
    // SKS-039 (Q-2435): the first automatic cast starts while the `AttackStart` is handled.
    let automatic = |message: ServerMessage| match message {
        ServerMessage::SkillFire(fire) if fire.skill == 34 => Some(()),
        _ => None,
    };
    world_message(&mut a.caster, automatic).await;
    a.tick(8).await;
    world_message(&mut a.caster, automatic).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-030: cast ids are per zone and wrap; a wrapped id that still belongs to a flight in the
/// air is passed over. Skill 8's flight takes its whole 60 s, so its id stays taken; with the
/// zone's next id set back to it, the next cast takes the id after it.
#[tokio::test]
async fn sks_030_a_new_cast_passes_over_the_id_of_a_flight_still_in_the_air() {
    let _timed = Timed::start("sks_030_wrapped_id");
    let mut a = Arena::start(1, false, false).await;
    a.caster.skill_cast(request(8, None, Some(GROUND))).unwrap();
    let flying = fire(&mut a.caster, 8).await;
    assert!(flying.landing > 0.0);
    a.command(Command::NextCastId(flying.cast)).await;
    a.caster.skill_cast(request(8, None, Some(GROUND))).unwrap();
    let next = fire(&mut a.caster, 8).await;
    assert_eq!(next.cast, flying.cast.wrapping_add(1));
    a.server.shutdown().await.unwrap();
}

/// WLD-098 (Q-2252): only a cast the client requested counts as a client message again at fire.
/// Under `regen.check = client` an automatic cast with a 2 s cast time (longer than the 1 s
/// `regen.interval`) takes its 10 mp at fire and brings no recovery then or on the next tick;
/// the client sent nothing since it started auto-attack.
#[tokio::test]
async fn wld_098_q_2252_an_automatic_cast_counts_no_client_message_at_fire() {
    let _timed = Timed::start("wld_098_automatic_fire");
    let skills = format!(
        "{}\n{}",
        include_str!("../../zone/skills_cast.toml")
            .replace("name = \"test.auto\"\n", "name = \"test.auto\"\ncast_time = 2\n"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let files = [
        ("tables/skills.toml", skills.as_str()),
        (
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\n\
             values = ['looks', 'interest', 'skills', 'npc', 'regen']",
        ),
        (
            "profile/regen.toml",
            "check = 'client'\ninterval = 1.0\nalive_interval = 60.0\ncombat_window = 0.0\n",
        ),
        (
            "profile/rules/regen.luau",
            "return { regen = function(entity)
                if entity.kind ~= 'player' then return {hp = 0, mp = 0} end
                return {hp = 0, mp = 5}
            end }",
        ),
    ];
    let rules = "rules.skill_cost = function(caster, skill)
    if skill.id == 34 then return {mp = 10, hp = 0, item_count = 1} end
    return {mp = 0, hp = 0, item_count = 1}
end
";
    let extras = ArenaExtras {
        rules,
        files: &files,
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
    a.caster.attack_start(a.npc).unwrap();
    // SKS-039 (Q-2435): the first automatic cast starts while the `AttackStart` is handled.
    world_message(&mut a.caster, |message| match message {
        ServerMessage::SkillCastStart(start) if start.skill == 34 => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(a.mp().await, 50);
    a.tick(41).await;
    world_message(&mut a.caster, |message| match message {
        ServerMessage::SkillFire(fire) if fire.skill == 34 => Some(()),
        _ => None,
    })
    .await;
    a.tick(1).await;
    assert_eq!(a.mp().await, 40);
    a.server.shutdown().await.unwrap();
}

/// SKS-036: an instant cast whose cost cannot be taken at fire answers `SkillFailed` without a
/// cast id and nothing else: its id was never announced, so no `SkillInterrupted` follows. The
/// reagent the cost names is carried (the checks pass) but its place is locked, so taking it fails.
#[tokio::test]
async fn sks_036_an_instant_cast_failing_at_fire_sends_no_interruption() {
    let _timed = Timed::start("sks_036_instant_fire_failure");
    let rules = "rules.skill_cost = function(caster, skill)
    if skill.id == 31 then return {mp = 0, hp = 0, item = 9001, item_count = 1} end
    return {mp = 0, hp = 0, item_count = 1}
end
";
    let mut a = Arena::with_rules(1, true, false, false, rules, "").await;
    a.command(Command::ItemRestrictions {
        entity: a.owner,
        locked: Some(ItemPlace { area: 1, index: 0 }),
    })
    .await;
    a.caster.skill_cast(request(31, None, None)).unwrap();
    let refused = failed(&mut a.caster, SkillCode::NoItem).await;
    assert_eq!((refused.skill, refused.cast), (31, None));
    zone_barrier(&mut a.caster, a.npc, |message| {
        matches!(message, ServerMessage::SkillInterrupted(_))
    })
    .await;
    a.server.shutdown().await.unwrap();
}

/// SKS-035 `hit` (Q-1605): `cast_keep` is the chance in percent that a main cast survives each hit;
/// a roll of 1–100 interrupts only above it, so at `cast_keep` 100 even a roll of 100 keeps the
/// cast: four hundred monster strikes (each rolled under `strikes_and_flagged`) never interrupt
/// skill 10.
#[tokio::test]
async fn sks_035_q_1605_a_cast_keep_of_100_survives_every_roll() {
    let _timed = Timed::start("sks_035_keep_100");
    let mut a = Arena::configured(
        1,
        false,
        false,
        false,
        None,
        ArenaExtras {
            rules: r#"
rules.hit_chance = function() return "miss" end
rules.damage = function() return { hp = 0, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0 } end
rules.relation = function(a, b)
    if a.id == b.id then return "self" end
    return "enemy"
end
"#,
            settings: "interrupt_on = 'strikes_and_flagged'",
            ..ArenaExtras::default()
        },
    )
    .await;
    let cast = own_start(&mut a, 10).await;
    for _ in 0..400 {
        a.command(Command::Strike {
            attacker: a.npc,
            target: a.owner,
        })
        .await;
    }
    assert_eq!(interruptions(&mut a, cast).await, []);
    a.server.shutdown().await.unwrap();
}

/// SKS-035 (`target_lost`): a cast whose skill affects `dead_friends` keeps its dead target while
/// the target stays in the caster's interest; the per-tick check does not count the death as a
/// loss, and the 1 s cast fires.
#[tokio::test]
async fn sks_035_a_dead_friends_cast_keeps_its_dead_target_in_view_through_the_ticks() {
    let _timed = Timed::start("sks_035_dead_friend_kept");
    let skills = format!(
        "{}\n{}\n{}",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
        include_str!("../../zone/skills_wave_b.toml").replace(
            "name = \"test.wave_b_201\"\n",
            "name = \"test.wave_b_201\"\ncast_time = 1\n"
        ),
    );
    let files = [("tables/skills.toml", skills.as_str())];
    let extras = ArenaExtras {
        files: &files,
        ..ArenaExtras::default()
    };
    let mut a = Arena::configured(1, false, false, false, Some(false), extras).await;
    a.command(Command::Kill(a.peer)).await;
    a.caster.skill_cast(request(201, Some(a.peer), None)).unwrap();
    let cast = world_message(&mut a.caster, |message| match message {
        ServerMessage::SkillCastStart(start) if start.skill == 201 => Some(start.cast),
        _ => None,
    })
    .await;
    a.tick(1).await;
    a.quiet_cast().await;
    a.tick(20).await;
    let fired = world_message(&mut a.caster, |message| match message {
        ServerMessage::SkillFire(fire) if fire.skill == 201 => Some(fire.cast),
        ServerMessage::SkillInterrupted(interrupted) => panic!("{interrupted:?}"),
        _ => None,
    })
    .await;
    assert_eq!(fired, cast);
    a.server.shutdown().await.unwrap();
}

/// SKS-036: an item cost with a count of 0 takes nothing, so it does not touch the inventory: the
/// cast fires while the caster's inventory waits on an item transfer's write (when any item edit
/// is refused as busy).
#[tokio::test]
async fn sks_036_a_zero_item_count_fires_while_an_item_transfer_is_pending() {
    let _timed = Timed::start("sks_036_zero_count_busy");
    let rules = "rules.skill_cost = function(caster, skill)
    if skill.id == 30 then return {mp = 0, hp = 0, item = 9001, item_count = 0} end
    return {mp = 0, hp = 0, item_count = 1}
end
";
    let mut a = Arena::with_rules(1, true, false, false, rules, "").await;
    let owner = a.owner;
    let pending = move |pending| Command::ItemTransferPending {
        entity: owner,
        pending,
    };
    a.command(pending(true)).await;
    land(&mut a.caster, 30, None, None).await;
    a.command(pending(false)).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-039 (Q-1293): a failed form choice cast is no automatic cast, so it leaves auto-attack on
/// under the default `skills.auto_attack_on_fail` (`stop`). Skill 601 opens a form choice whose
/// one row casts skill 602, which costs an item the caster lacks; the choice fails `no_item`
/// and the automatic skill still casts at its next interval.
#[tokio::test]
async fn sks_039_q_1293_a_failed_form_choice_cast_keeps_auto_attack_on() {
    let _timed = Timed::start("sks_039_form_choice_fail");
    let skills = format!(
        "{}\n{}\n[[row]]\nid = 601\nname = \"test.choice\"\naim = \"self\"\naffects = \"self\"\n\
         [[row]]\nid = 602\nname = \"test.pick\"\naim = \"self\"\naffects = \"self\"\nitem = 9999\nitem_count = 1\n",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let effects = format!(
        "{}\n{}\n[[row]]\nskill = 601\norder = 0\nkind = \"choice\"\nchoice_list = 4\n\
         [[row]]\nskill = 602\norder = 0\nkind = \"spell\"\namount = 1\n",
        include_str!("../../zone/skills_cast_effects.toml"),
        include_str!("../../zone/skills_effects_rows.toml"),
    );
    let files = [
        ("tables/skills.toml", skills.as_str()),
        ("tables/skill_effects.toml", effects.as_str()),
        (
            "tables/form_choices.toml",
            "[[row]]\nid = 1\nlist = 4\nname = 'test.pick'\ngroup = 1\nskill = 602\ntag = 0\n",
        ),
    ];
    let extras = ArenaExtras {
        files: &files,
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
    a.caster.attack_start(a.npc).unwrap();
    // SKS-039 (Q-2435): the first automatic cast starts while the `AttackStart` is handled.
    let automatic = |message: ServerMessage| match message {
        ServerMessage::SkillFire(fire) if fire.skill == 34 => Some(()),
        _ => None,
    };
    world_message(&mut a.caster, automatic).await;
    a.caster.skill_cast(request(601, None, None)).unwrap();
    let token = world_message(&mut a.caster, |message| match message {
        ServerMessage::FormChoiceOpen(open) => Some(open.token),
        _ => None,
    })
    .await;
    a.caster
        .form_choose(cs_bot::proto::FormChoose {
            seq: 81,
            token,
            row: 1,
        })
        .unwrap();
    let refused = world_message(&mut a.caster, |message| match message {
        ServerMessage::SkillFailed(failed) => Some(failed),
        _ => None,
    })
    .await;
    assert_eq!((refused.skill, refused.code), (602, SkillCode::NoItem));
    a.tick(10).await;
    world_message(&mut a.caster, automatic).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-039: the automatic skill's interval adds its cast time to `skills.auto_attack_gap`: with a
/// 1 s cast time and the 0.5 s gap the next automatic cast starts 1.5 s (30 ticks) after the last
/// one started, not as soon as the first fires (20 ticks).
#[tokio::test]
async fn sks_039_the_automatic_interval_adds_the_cast_time_to_the_gap() {
    let _timed = Timed::start("sks_039_interval_cast_time");
    let skills = format!(
        "{}\n{}",
        include_str!("../../zone/skills_cast.toml")
            .replace("name = \"test.auto\"\n", "name = \"test.auto\"\ncast_time = 1\n"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let files = [("tables/skills.toml", skills.as_str())];
    let extras = ArenaExtras {
        files: &files,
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
    a.caster.attack_start(a.npc).unwrap();
    // SKS-039 (Q-2435): the first automatic cast starts while the `AttackStart` is handled.
    let started = |message: ServerMessage| match message {
        ServerMessage::SkillCastStart(start) if start.skill == 34 => Some(()),
        _ => None,
    };
    world_message(&mut a.caster, started).await;
    a.tick(25).await;
    world_message(&mut a.caster, |message| match message {
        ServerMessage::SkillFire(fire) if fire.skill == 34 => Some(()),
        _ => None,
    })
    .await;
    zone_barrier(
        &mut a.caster,
        a.npc,
        |message| matches!(message, ServerMessage::SkillCastStart(start) if start.skill == 34),
    )
    .await;
    a.tick(6).await;
    world_message(&mut a.caster, started).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-110 `skill_cost.on_effect` (Q-2375): with `on_effect` the `mp` cost is checked before the
/// cast as always but taken only when an effect took hold on the target. A status that lands
/// takes it once, in a vitals update after `SkillFire` and just before the cast's `SkillEffect`
/// (Q-2389), also when two effects take hold; against an immune target the cast still fires and
/// starts its cooldown and the mana stays; an `mp` above the caster's mana is refused `no_mp` as
/// before. Without the field (or with a wrong-typed one,
/// which fails the call and falls back to the columns) the mana is taken at fire, immune or not.
#[tokio::test]
async fn sks_110_q_2375_an_on_effect_mp_cost_is_taken_only_when_an_effect_takes_hold() {
    let _timed = Timed::start("sks_110_q_2375");
    let rules = "rules.skill_cost = function(caster, skill)
    if skill.id == 290 or skill.id == 291 or skill.id == 292 then
        return {mp = 7, hp = 0, item_count = 0, on_effect = true}
    end
    if skill.id == 293 then return {mp = 7, hp = 0, item_count = 0} end
    if skill.id == 294 then return {mp = 60, hp = 0, item_count = 0, on_effect = true} end
    if skill.id == 295 then return {mp = 7, hp = 0, item_count = 0, on_effect = 1} end
    return {mp = 0, hp = 0, item_count = 1}
end
";
    let names = [
        (290, "test.effect_cost"),
        (291, "test.effect_cost_twice"),
        (292, "test.effect_cost_immune"),
        (293, "test.fire_cost_immune"),
        (294, "test.effect_cost_short"),
        (295, "test.effect_cost_wrong_type"),
    ];
    let rows: String = names
        .iter()
        .map(|(id, name)| {
            format!(
                "[[row]]\nid = {id}\nname = \"{name}\"\naim = \"target\"\naffects = \"everyone\"\n\
                 range_mode = \"unlimited\"\ncooldown = 5\nmp_cost = 3\n"
            )
        })
        .collect();
    let effects: String = names
        .iter()
        .map(|(id, _)| {
            format!(
                "[[row]]\nskill = {id}\norder = 0\nkind = \"status\"\nstatus = 4\nduration = -1\n\
                 beneficial = false\n"
            )
        })
        .chain([
            "[[row]]\nskill = 291\norder = 1\nkind = \"spell\"\namount = -1\nhit_mode = \"always\"\n"
                .to_owned(),
        ])
        .collect();
    let skills = format!(
        "{}\n{}\n{rows}",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let effects = format!(
        "{}\n{}\n{effects}",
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
    let mut a = Arena::configured(1, false, false, false, None, extras).await;
    let peer = a.peer;
    let full = a.mp().await;

    // The status takes hold: 7 mp once, in a vitals update just before the `SkillEffect` (Q-2389).
    a.caster.skill_cast(request(290, Some(peer), None)).unwrap();
    let paid = full - 7;
    let order = timeout(WATCHDOG, async {
        let mut order = Vec::new();
        while order.len() < 3 {
            match a.caster.recv().await.unwrap() {
                ServerMessage::SkillFire(fire) if fire.skill == 290 => order.push("fire"),
                ServerMessage::SkillEffect(effect) => {
                    assert_eq!(effect.entries[0].result, SkillHitResult::Hit);
                    order.push("effect");
                }
                ServerMessage::SelfStats(stats) if stats.mp == paid => order.push("cost"),
                _ => {}
            }
        }
        order
    })
    .await
    .unwrap();
    assert_eq!(order, ["fire", "cost", "effect"]);
    assert_eq!(a.mp().await, paid);

    // A status and a spell both take hold: still 7 mp, once per cast.
    let both = land(&mut a.caster, 291, Some(peer), None).await;
    assert_eq!(
        (both.entries[0].result, both.entries[0].hp),
        (SkillHitResult::Hit, -1)
    );
    assert_eq!(a.mp().await, paid - 7);

    // Immune: nothing takes hold, so the mana stays; the cast fired and its cooldown runs.
    a.command(Command::Protect(peer, true)).await;
    let before = a.mp().await;
    a.caster.skill_cast(request(292, Some(peer), None)).unwrap();
    let shot = fire(&mut a.caster, 292).await;
    assert_eq!(shot.cooldown, Some(5.0));
    let immune = effect(&mut a.caster, shot.cast).await;
    assert_eq!(immune.entries[0].result, SkillHitResult::Immune);
    assert_eq!(a.mp().await, before);
    a.caster.skill_cast(request(292, Some(peer), None)).unwrap();
    failed(&mut a.caster, SkillCode::Cooldown).await;

    // Without `on_effect` the cost is taken at fire, even against the immune target.
    let plain = land(&mut a.caster, 293, Some(peer), None).await;
    assert_eq!(plain.entries[0].result, SkillHitResult::Immune);
    assert_eq!(a.mp().await, before - 7);

    // The check before the cast is unchanged: more mp than the caster has is refused.
    a.caster.skill_cast(request(294, Some(peer), None)).unwrap();
    failed(&mut a.caster, SkillCode::NoMp).await;
    assert_eq!(a.mp().await, before - 7);

    // A wrong-typed `on_effect` fails the call like any wrong-typed output: the columns apply.
    let fallback = land(&mut a.caster, 295, Some(peer), None).await;
    assert_eq!(fallback.entries[0].result, SkillHitResult::Immune);
    assert_eq!(a.mp().await, before - 10);
    a.server.shutdown().await.unwrap();
}

/// SKS-110 `skill_cost.on_effect` (Q-2438): cast `skill` at `target`, the caster's mana being `before`; the order
/// of its `SkillFire`, of any vitals update lowering the caster's mana, and of its `SkillEffect`, with that effect.
async fn on_effect_order(
    a: &mut Arena,
    skill: u32,
    target: EntityId,
    before: u32,
) -> (Vec<&'static str>, SkillEffect) {
    a.caster.skill_cast(request(skill, Some(target), None)).unwrap();
    timeout(WATCHDOG, async {
        let mut order = Vec::new();
        let mut cast = None;
        loop {
            match a.caster.recv().await.unwrap() {
                ServerMessage::SkillFire(fire) if fire.skill == skill => {
                    cast = Some(fire.cast);
                    order.push("fire");
                }
                ServerMessage::SelfStats(stats) if stats.mp < before => order.push("cost"),
                ServerMessage::SkillEffect(effect) if Some(effect.cast) == cast => {
                    order.push("effect");
                    return (order, effect);
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap()
}

/// SKS-110 `skill_cost.on_effect` (Q-2438, KOP-163): a status that lands on an NPC never takes hold for the cost,
/// whatever its `npc_effect`. Cast at a monster, a one-target status skill with `on_effect` fires and lands `hit`
/// (the status is held), but no mana is taken and no vitals update carries a cost, with a status of `npc_effect`
/// false (14) or true (4). At a player the same skill's mana is taken in a vitals update after its `SkillFire` and
/// just before its `SkillEffect` (Q-2389). A spell of the cast on the monster still takes hold, and without
/// `on_effect` the cost is taken at fire, before the landing, at the monster too.
#[tokio::test]
async fn sks_110_q_2438_a_status_on_a_monster_takes_no_on_effect_mana() {
    let _timed = Timed::start("sks_110_q_2438");
    let rules = "rules.skill_cost = function(caster, skill)
    if skill.id >= 296 and skill.id <= 298 then
        return {mp = 7, hp = 0, item_count = 0, on_effect = true}
    end
    if skill.id == 299 then return {mp = 7, hp = 0, item_count = 0} end
    return {mp = 0, hp = 0, item_count = 1}
end
";
    // 296: status 14 (`npc_effect` false); 297: status 4 (`npc_effect` true); 298: status 14 and a spell; 299: status
    // 14 paid at fire.
    let statuses = [(296, 14), (297, 4), (298, 14), (299, 14)];
    let rows: String = statuses
        .iter()
        .map(|(id, _)| {
            format!(
                "[[row]]\nid = {id}\nname = \"test.status_cost_{id}\"\naim = \"target\"\naffects = \"everyone\"\n\
                 range_mode = \"unlimited\"\ncooldown = 0\nmp_cost = 3\n"
            )
        })
        .collect();
    let effects: String = statuses
        .iter()
        .map(|(id, status)| {
            format!(
                "[[row]]\nskill = {id}\norder = 0\nkind = \"status\"\nstatus = {status}\nduration = -1\n\
                 beneficial = false\n"
            )
        })
        .chain([
            "[[row]]\nskill = 298\norder = 1\nkind = \"spell\"\namount = -1\nhit_mode = \"always\"\n"
                .to_owned(),
        ])
        .collect();
    let skills = format!(
        "{}\n{}\n{rows}",
        include_str!("../../zone/skills_cast.toml"),
        include_str!("../../zone/skills_effects.toml"),
    );
    let effects = format!(
        "{}\n{}\n{effects}",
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
    let mut a = Arena::configured(1, false, false, false, None, extras).await;
    let (npc, peer) = (a.npc, a.peer);
    let full = a.mp().await;

    // At the monster: the cast fires and its status lands `hit`, but nothing takes hold for the cost.
    for skill in [296, 297] {
        let (order, landed) = on_effect_order(&mut a, skill, npc, full).await;
        assert_eq!(order, ["fire", "effect"], "{skill}");
        assert_eq!(
            (landed.entries[0].target, landed.entries[0].result),
            (npc, SkillHitResult::Hit),
            "{skill}"
        );
        assert_eq!(a.mp().await, full, "{skill}");
    }

    // At a player the status takes hold: 7 mp, just before the `SkillEffect`.
    let (order, landed) = on_effect_order(&mut a, 296, peer, full).await;
    assert_eq!(order, ["fire", "cost", "effect"]);
    assert_eq!(landed.entries[0].result, SkillHitResult::Hit);
    let paid = full - 7;
    assert_eq!(a.mp().await, paid);

    // A spell takes hold on the monster: the cost is taken, once.
    let (order, landed) = on_effect_order(&mut a, 298, npc, paid).await;
    assert_eq!(order, ["fire", "cost", "effect"]);
    assert_eq!(
        (landed.entries[0].result, landed.entries[0].hp),
        (SkillHitResult::Hit, -1)
    );
    assert_eq!(a.mp().await, paid - 7);

    // Without `on_effect` the cost is taken at fire, at the monster too.
    let (order, _) = on_effect_order(&mut a, 299, npc, paid - 7).await;
    assert_eq!(order, ["fire", "cost", "effect"]);
    assert_eq!(a.mp().await, paid - 14);
    a.server.shutdown().await.unwrap();
}

/// The caster arena with skill 34 (instant, main slot, at a target) striking with a weapon
/// strike and an `action_time` of 1 s (20 ticks), with `skills.busy_through_action = busy`.
async fn melee_skill_arena(busy: bool) -> Arena {
    let rules = r#"
rules.skill_timing = function(caster, skill)
    return {cast_time = skill.cast_time, cooldown = skill.cooldown,
            action_time = if skill.id == 34 then 1 else 0}
end
"#;
    let settings = format!("busy_through_action = {busy}");
    let effects = format!(
        "{}\n{}\n[[row]]\nskill = 34\norder = 0\nkind = \"strike\"\nhit_mode = \"always\"\n",
        include_str!("../../zone/skills_cast_effects.toml"),
        include_str!("../../zone/skills_effects_rows.toml"),
    );
    let files = [("tables/skill_effects.toml", effects.as_str())];
    let extras = ArenaExtras {
        rules,
        settings: &settings,
        files: &files,
        ..ArenaExtras::default()
    };
    let a = Arena::configured(1, false, false, false, None, extras).await;
    a.command(Command::MoveNpc(a.npc, [7.0, 0.0, 4.0])).await;
    a
}

/// The caster's next own `AttackResult`.
async fn own_attack(a: &mut Arena) {
    let owner = a.owner;
    world_message(&mut a.caster, |message| match message {
        ServerMessage::AttackResult(hit) if hit.attacker == owner => Some(()),
        _ => None,
    })
    .await;
}

/// No own `AttackResult` queued for the caster up to a zone round trip.
async fn no_own_attack(a: &mut Arena) {
    let (owner, npc) = (a.owner, a.npc);
    zone_barrier(&mut a.caster, npc, own_strike(owner)).await;
}

/// Skill 34 at the arena's NPC, fired at once.
async fn melee_skill(a: &mut Arena) {
    let npc = a.npc;
    a.caster.skill_cast(request(34, Some(npc), None)).unwrap();
    let shot = fire(&mut a.caster, 34).await;
    assert_eq!(shot.landing, 0.0);
    effect(&mut a.caster, shot.cast).await;
}

/// How auto-attack stands around the skill in
/// [`wld_030_sks_034_q_2289_auto_attack_switched_on_after_a_skill_strikes_on_the_first_tick`].
#[derive(Clone, Copy, Debug, PartialEq)]
enum BeforeSkill {
    /// Auto-attack never ran.
    Off,
    /// Auto-attack ran and struck before the skill; `AttackStop` after it.
    Stopped,
    /// Auto-attack ran and struck before the skill; `AttackStop` before it.
    StoppedFirst,
}

/// WLD-030, WLD-080, SKS-034 (Q-2289, engine#43 16063): an instant main melee skill at a monster
/// in reach, then, after the skill's action has ended (20 ticks), `AttackStart` on the same
/// target: it swings while the `AttackStart` is handled (Q-2553), whether or not auto-attack ran
/// before the skill (and was stopped), with `skills.busy_through_action` on and off.
#[tokio::test]
async fn wld_030_sks_034_q_2289_auto_attack_switched_on_after_a_skill_strikes_on_the_first_tick() {
    let _timed = Timed::start("wld_030_switch_on_after_skill");
    for busy in [true, false] {
        for before in [BeforeSkill::Off, BeforeSkill::Stopped, BeforeSkill::StoppedFirst] {
            let mut a = melee_skill_arena(busy).await;
            let npc = a.npc;
            if before != BeforeSkill::Off {
                a.caster.attack_start(npc).unwrap();
                own_attack(&mut a).await;
                if before == BeforeSkill::StoppedFirst {
                    a.caster.attack_stop().unwrap();
                    no_own_attack(&mut a).await;
                }
            }
            melee_skill(&mut a).await;
            if before == BeforeSkill::Stopped {
                a.caster.attack_stop().unwrap();
                no_own_attack(&mut a).await;
            }
            a.tick(25).await;
            no_own_attack(&mut a).await;
            a.caster.attack_start(npc).unwrap();
            own_attack(&mut a).await;
            // The interval (5 ticks) paces the next.
            a.tick(4).await;
            no_own_attack(&mut a).await;
            a.tick(1).await;
            own_attack(&mut a).await;
            a.server.shutdown().await.unwrap();
        }
    }
}

/// WLD-030, WLD-080, SKS-034 (Q-2289): auto-attack stays on through an instant main melee skill;
/// `AttackStart` again on the same target inside the skill's action (10 ticks after its fire, the
/// interval long passed) ends the pause and the first tick after it swings: a repeated
/// `AttackStart` strikes nothing itself (Q-1753). The first swing falls while the first
/// `AttackStart` is handled (Q-2553).
#[tokio::test]
async fn wld_030_sks_034_q_2289_attack_start_during_the_action_of_a_skill_under_auto_attack_swings() {
    let _timed = Timed::start("wld_030_restart_in_action");
    for busy in [true, false] {
        let mut a = melee_skill_arena(busy).await;
        let npc = a.npc;
        a.caster.attack_start(npc).unwrap();
        own_attack(&mut a).await;
        melee_skill(&mut a).await;
        if busy {
            a.tick(10).await;
            no_own_attack(&mut a).await;
            a.caster.attack_start(npc).unwrap();
            no_own_attack(&mut a).await;
        } else {
            a.tick(4).await;
            no_own_attack(&mut a).await;
        }
        a.tick(1).await;
        own_attack(&mut a).await;
        a.server.shutdown().await.unwrap();
    }
}

/// WLD-030, WLD-080, SKS-034 (Q-2289, engine#43 16073): the played `warrior/auto-skills-ctm`
/// session on the test clock (20 Hz, a 1.15 s interval of 23 ticks, a 1.34 s action): auto-attack
/// on with five swings and off again, an instant main melee skill 1.7 s later and again 4 s after
/// it, no swing between, then `AttackStart` 1.7 s after the second: it swings while that
/// `AttackStart` is handled, as the first did (Q-2553).
#[tokio::test]
async fn wld_030_sks_034_q_2289_switch_on_after_two_skills_strikes_on_the_first_tick() {
    let _timed = Timed::start("wld_030_two_skills");
    let rules = r#"
rules.skill_timing = function(caster, skill)
    return {cast_time = skill.cast_time, cooldown = skill.cooldown,
            action_time = if skill.id == 34 then 1.34 else 0}
end
rules.derive_stats = function(c)
    return { hp_max = 100, mp_max = 50, attack_interval = 1.15, attack_reach = 2,
             values = { cast_speed = 1, attack = 10 } }
end
rules.damage = function() return { hp = 1, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0 } end
"#;
    let effects = format!(
        "{}\n{}\n[[row]]\nskill = 34\norder = 0\nkind = \"strike\"\nhit_mode = \"always\"\n",
        include_str!("../../zone/skills_cast_effects.toml"),
        include_str!("../../zone/skills_effects_rows.toml"),
    );
    // The NPC either stays a peaceful object or fights back once struck, as a monster does.
    let fighter = include_str!("../../zone/combat_rows.toml").replacen(
        "id = 1\nmp_max = 10\naggression = \"peaceful\"\nflags = [\"object\"]\n",
        "id = 1\nmp_max = 10\n",
        1,
    );
    assert_ne!(fighter, include_str!("../../zone/combat_rows.toml"));
    for (busy, fights) in [(true, false), (false, false), (true, true), (false, true)] {
        let settings = format!("busy_through_action = {busy}");
        let mut files = vec![("tables/skill_effects.toml", effects.as_str())];
        if fights {
            files.push(("tables/npc_combat.toml", fighter.as_str()));
        }
        let extras = ArenaExtras {
            rules,
            settings: &settings,
            files: &files,
            ..ArenaExtras::default()
        };
        let mut a = Arena::configured(1, false, false, false, None, extras).await;
        let npc = a.npc;
        a.command(Command::MoveNpc(npc, [7.0, 0.0, 4.0])).await;
        a.caster.target(Some(npc)).unwrap();
        a.caster.attack_start(npc).unwrap();
        own_attack(&mut a).await;
        for _ in 0..4 {
            a.tick(22).await;
            no_own_attack(&mut a).await;
            a.tick(1).await;
            own_attack(&mut a).await;
        }
        a.tick(3).await;
        a.caster.attack_stop().unwrap();
        no_own_attack(&mut a).await;
        a.tick(34).await;
        melee_skill(&mut a).await;
        a.tick(80).await;
        no_own_attack(&mut a).await;
        melee_skill(&mut a).await;
        a.tick(34).await;
        no_own_attack(&mut a).await;
        a.caster.attack_start(npc).unwrap();
        own_attack(&mut a).await;
        a.server.shutdown().await.unwrap();
    }
}

/// What the player does in the middle of a swing in
/// [`wld_030_wld_080_a_side_turn_escape_or_weapon_change_keeps_the_next_swing_on_schedule`].
#[derive(Clone, Copy, Debug, PartialEq)]
enum MidSwing {
    /// A turn in place: two `MoveInput`s 0.1 s apart that change only the heading.
    SideTurn,
    /// Escape: nothing reaches the server.
    Escape,
    /// A weapon put in the hand.
    WeaponChange,
}

/// WLD-030, WLD-080 (engine#43 16090, spec fb36071: "a side turn, Escape or a weapon change never
/// skips a hit"): with a 1.15 s interval (23 ticks), a side turn, an Escape or a weapon change
/// 0.76 s after a swing leaves the next swing on its tick, 23 ticks after the last, and the one
/// after it 23 ticks later again. The first swing falls while the `AttackStart` is handled
/// (Q-2553).
#[tokio::test]
async fn wld_030_wld_080_a_side_turn_escape_or_weapon_change_keeps_the_next_swing_on_schedule() {
    let _timed = Timed::start("wld_080_mid_swing");
    let rules = r#"
rules.derive_stats = function(c)
    return { hp_max = 100, mp_max = 50, attack_interval = 1.15, attack_reach = 2,
             values = { cast_speed = 1, attack = 10 } }
end
rules.damage = function() return { hp = 1, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0 } end
"#;
    // Item 9005 as a weapon no `skills.auto_attack` row matches, so swings stay strikes.
    let items = ITEMS.replacen("kind = 77", "kind = 78", 1);
    assert_ne!(items, ITEMS);
    let files = [("tables/items.toml", items.as_str())];
    for mid in [MidSwing::SideTurn, MidSwing::Escape, MidSwing::WeaponChange] {
        let extras = ArenaExtras {
            rules,
            files: &files,
            ..ArenaExtras::default()
        };
        let mut a = Arena::configured(1, false, false, false, None, extras).await;
        let npc = a.npc;
        a.command(Command::MoveNpc(npc, [7.0, 0.0, 4.0])).await;
        a.caster.target(Some(npc)).unwrap();
        a.caster.attack_start(npc).unwrap();
        own_attack(&mut a).await;
        a.tick(15).await;
        no_own_attack(&mut a).await;
        let turn = |seq, heading| MoveInput {
            heading,
            ..walk(ORIGIN, seq, MoveMode::Stop)
        };
        match mid {
            MidSwing::SideTurn => {
                a.caster.move_input(turn(1, 0.3)).unwrap();
                no_own_attack(&mut a).await;
                a.tick(2).await;
                a.caster.move_input(turn(2, 0.6)).unwrap();
            }
            MidSwing::Escape => a.tick(2).await,
            MidSwing::WeaponChange => {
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
                a.tick(2).await;
            }
        }
        no_own_attack(&mut a).await;
        // 17 ticks since the swing; the next falls due at 23.
        a.tick(5).await;
        no_own_attack(&mut a).await;
        a.tick(1).await;
        own_attack(&mut a).await;
        a.tick(22).await;
        no_own_attack(&mut a).await;
        a.tick(1).await;
        own_attack(&mut a).await;
        a.server.shutdown().await.unwrap();
    }
}

/// Starts the caster's own 2 s cast of skill 33 and runs `ticks` ticks of it; its cast.
async fn own_timed_cast(a: &mut Arena, ticks: u64) -> u32 {
    a.caster.skill_cast(request(33, None, None)).unwrap();
    let own = start(&mut a.caster, 33).await;
    a.tick(ticks).await;
    a.quiet_cast().await;
    own.cast
}

/// SKS-039 (Q-2536): a switch-on that ends the caster's own main cast before its fire (a
/// `SkillCancel` with the `AttackStart`, either first, both 17 ms into tick 3) loses the first
/// automatic cast to it: none starts with the `AttackStart`, and the first starts one interval
/// (1 s: 0.5 s cast time + 0.5 s gap) after it, on boundary 24, the first at or after it, and
/// the chain goes on from there (the next on 44). Old code started one with the `AttackStart`
/// (cancel first) or on boundary 4 (`AttackStart` first).
#[tokio::test]
async fn sks_039_q_2536_a_switch_on_that_cancels_a_cast_loses_the_first_shot_in_either_order() {
    let _timed = Timed::start("sks_039_q_2536_orders");
    for cancel_first in [true, false] {
        let mut a = timed_automatic_arena("", "").await;
        let npc = a.npc;
        let own = own_timed_cast(&mut a, 3).await;
        a.command(Command::RequestOffset(std::time::Duration::from_millis(17)))
            .await;
        if cancel_first {
            a.caster.skill_cancel().unwrap();
            a.caster.attack_start(npc).unwrap();
        } else {
            a.caster.attack_start(npc).unwrap();
            a.caster.skill_cancel().unwrap();
        }
        interrupted(&mut a.caster, own, SkillInterruptedReason::Cancelled).await;
        zone_barrier(&mut a.caster, npc, automatic_cast).await;
        a.tick(20).await;
        zone_barrier(&mut a.caster, npc, automatic_cast).await;
        a.tick(1).await;
        automatic_start(&mut a).await;
        a.tick(10).await;
        automatic_fire(&mut a).await;
        a.tick(9).await;
        zone_barrier(&mut a.caster, npc, automatic_cast).await;
        a.tick(1).await;
        automatic_start(&mut a).await;
        a.server.shutdown().await.unwrap();
    }
}

/// SKS-039, SKC-057 (Q-2536): a `SkillCancel` and an `AttackStart` one tick period apart (17 ms
/// into ticks 3 and 4) are no frame's pair: the cancel ends the own cast alone, and the
/// `AttackStart` after it starts the first automatic cast at once (Q-2435), none lost.
#[tokio::test]
async fn sks_039_q_2536_a_cancel_a_tick_before_the_attack_start_loses_no_shot() {
    let _timed = Timed::start("sks_039_q_2536_apart");
    let offset = std::time::Duration::from_millis(17);
    let mut a = timed_automatic_arena("", "").await;
    let npc = a.npc;
    let own = own_timed_cast(&mut a, 3).await;
    a.command(Command::RequestOffset(offset)).await;
    a.caster.skill_cancel().unwrap();
    interrupted(&mut a.caster, own, SkillInterruptedReason::Cancelled).await;
    a.tick(1).await;
    a.command(Command::RequestOffset(offset)).await;
    a.caster.attack_start(npc).unwrap();
    automatic_start(&mut a).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-039, SKC-057 (Q-2536): an `AttackStart` while the own main cast casts (17 ms into tick 3)
/// and a `SkillCancel` of that cast two ticks later are no frame's pair: the first automatic
/// cast is not lost to the cast and starts within two ticks of the cancel, not one interval
/// after the `AttackStart` (on 24).
#[tokio::test]
async fn sks_039_q_2536_an_attack_start_two_ticks_before_the_cancel_loses_no_shot() {
    let _timed = Timed::start("sks_039_q_2536_started_apart");
    let offset = std::time::Duration::from_millis(17);
    let mut a = timed_automatic_arena("", "").await;
    let npc = a.npc;
    let own = own_timed_cast(&mut a, 3).await;
    a.command(Command::RequestOffset(offset)).await;
    a.caster.attack_start(npc).unwrap();
    zone_barrier(&mut a.caster, npc, automatic_cast).await;
    a.tick(2).await;
    a.command(Command::RequestOffset(offset)).await;
    a.caster.skill_cancel().unwrap();
    interrupted(&mut a.caster, own, SkillInterruptedReason::Cancelled).await;
    a.tick(2).await;
    automatic_start(&mut a).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-039 (Q-2536): only a switch-on while the own main cast casts waits for a cancel. A chain
/// started on tick 0 (1 s: next due on 20) is switched off on 12 and on again 17 ms into it, no
/// own cast running, so its first automatic cast waits for the running interval; an own cast
/// started 10 ms later and cancelled 10 ms after that, in the `AttackStart`'s frame, ends no cast
/// the switch-on found, and the first one still starts on 20, none lost.
#[tokio::test]
async fn sks_039_q_2536_a_cast_started_after_the_switch_on_loses_no_shot() {
    let _timed = Timed::start("sks_039_q_2536_after");
    let at = std::time::Duration::from_millis;
    let mut a = timed_automatic_arena("", "").await;
    let npc = a.npc;
    a.caster.attack_start(npc).unwrap();
    automatic_start(&mut a).await;
    a.tick(10).await;
    automatic_fire(&mut a).await;
    a.tick(2).await;
    a.caster.attack_stop().unwrap();
    zone_barrier(&mut a.caster, npc, automatic_cast).await;
    a.command(Command::RequestOffset(at(17))).await;
    a.caster.attack_start(npc).unwrap();
    zone_barrier(&mut a.caster, npc, automatic_cast).await;
    a.command(Command::RequestOffset(at(27))).await;
    a.caster.skill_cast(request(33, None, None)).unwrap();
    let own = start(&mut a.caster, 33).await;
    a.command(Command::RequestOffset(at(37))).await;
    a.caster.skill_cancel().unwrap();
    interrupted(&mut a.caster, own.cast, SkillInterruptedReason::Cancelled).await;
    a.tick(7).await;
    zone_barrier(&mut a.caster, npc, automatic_cast).await;
    a.tick(1).await;
    automatic_start(&mut a).await;
    a.server.shutdown().await.unwrap();
}

/// SKS-039 (Q-2536): after the own cast's fire, and for basic strikes, nothing changes. A cancel
/// with the `AttackStart` after the fire leaves the first automatic cast to start with the
/// `AttackStart` (Q-2435); without an automatic row the first basic swing falls while the
/// `AttackStart` is handled, after the cancel (WLD-080, Q-2553), as an automatic cast does. (That a running interval due later still is kept is
/// `sks_039_q_2536_a_switch_on_that_ends_a_cast_loses_the_first_shot`: with one interval in force
/// the running one always ends before the `AttackStart` + it, and the `AttackStart` ends the
/// pause after a fire, so a zone cannot reach it.)
#[tokio::test]
async fn sks_039_q_2536_a_cancel_after_the_fire_and_basic_strikes_are_unchanged() {
    let _timed = Timed::start("sks_039_q_2536_unchanged");
    let offset = std::time::Duration::from_millis(17);
    // After the fire: the `AttackStart` starts the first automatic cast at once.
    let mut a = timed_automatic_arena("", "").await;
    let npc = a.npc;
    let own = own_timed_cast(&mut a, 39).await;
    a.tick(1).await;
    assert_eq!(fire(&mut a.caster, 33).await.cast, own);
    effect(&mut a.caster, own).await;
    a.command(Command::RequestOffset(offset)).await;
    a.caster.skill_cancel().unwrap();
    a.caster.attack_start(npc).unwrap();
    automatic_start(&mut a).await;
    a.server.shutdown().await.unwrap();

    // Basic strikes: the first swing while the `AttackStart` is handled.
    let mut a = Arena::start(1, false, false).await;
    let npc = a.npc;
    a.command(Command::MoveNpc(npc, [7.0, 0.0, 4.0])).await;
    let own = own_timed_cast(&mut a, 3).await;
    a.command(Command::RequestOffset(offset)).await;
    a.caster.skill_cancel().unwrap();
    a.caster.attack_start(npc).unwrap();
    interrupted(&mut a.caster, own, SkillInterruptedReason::Cancelled).await;
    own_attack(&mut a).await;
    a.server.shutdown().await.unwrap();
}

/// WLD-080, SKS-039 (Q-1293): under the default `skills.auto_attack_on_fail` (`stop`) the reach
/// test applies to automatic casts: with the monster 9.5 m away (out of reach, still in view)
/// auto-attack waits, no automatic cast tried or refused, and once it is back within reach the
/// first one starts.
#[tokio::test]
async fn sks_039_q_1293_an_automatic_cast_out_of_reach_waits_under_stop() {
    let _timed = Timed::start("sks_039_q_1293_reach");
    let mut a = timed_automatic_arena("", "").await;
    let npc = a.npc;
    a.command(Command::MoveNpc(npc, [15.5, 0.0, 4.0])).await;
    a.caster.attack_start(npc).unwrap();
    zone_barrier(&mut a.caster, npc, automatic_cast).await;
    a.tick(25).await;
    zone_barrier(&mut a.caster, npc, automatic_cast).await;
    a.command(Command::MoveNpc(npc, [7.0, 0.0, 4.0])).await;
    a.tick(1).await;
    automatic_start(&mut a).await;
    a.server.shutdown().await.unwrap();
}
