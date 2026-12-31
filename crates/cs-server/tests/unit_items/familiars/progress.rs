//! specs/4C §6 to §8: stats, strikes, familiar casts, death, experience, levels, satiety and
//! feeding. Ports of the socket tests in `tests/zone/familiars/combat.rs`.

use cs_bot::Bot;
use cs_bot::proto::*;
use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply};
use cs_storage::GmLevel;

use super::super::{Timed, instance, message, session_barrier};
use super::kit::*;

fn assert_stats(pet: &CompanionInfo, level: u16, hp: u32, attack: u32) {
    assert_eq!(
        (
            pet.level,
            pet.hp_max,
            pet.mp_max,
            pet.attack,
            pet.defence,
            pet.resists.as_slice()
        ),
        (level, hp, 20, attack, 7, &[2, 4][..])
    );
}

async fn feed_denied(bot: &mut Bot, seq: u16, index: u16, serial: u64, detail: &str, satiety: u16) {
    bot.familiar_feed(FamiliarFeed {
        seq,
        at: Pos { area: 1, index },
        serial,
    })
    .unwrap();
    let result = feed_result(bot, seq).await;
    assert_eq!(
        (
            result.code,
            result.detail.as_ref().map(|detail| detail.text.as_str()),
            result.gain,
            result.satiety
        ),
        (ItemCode::NotAllowed, Some(detail), 0, satiety)
    );
}

/// FMS-050: stats at levels 1, 10 and `level_max` follow the kind's level-1 values plus the
/// per-level values (0.7 × 9 = 6). FMS-051: a companion's damage counts as its owner's.
/// FMS-052: familiar casts are refused with no summoned familiar (`familiars.none`), for a skill
/// whose caster is not `familiar`, for another kind or a level below `required` (`not_known`),
/// for mp, hp, a missing target, range, a stun, hunger (`familiars.hungry`) and a missing item;
/// an `owner` skill puts its status on the owner. FMS-053: a familiar knows the `familiar` skills
/// its kind and level allow. FMS-055 and FMS-062: a death costs 5 % of the level's
/// experience, reported before `CompanionGone { died }`, and blocks summons for 30 s.
/// FMS-003: the `caster` and `familiar_kinds` skill columns.
#[tokio::test]
async fn fms_003_050_055_cast_refusals_owner_buff_scaled_stats_and_death_loss() {
    let _timed = Timed::start("fms_050_055");
    let skills = format!(
        "{SKILLS}
[[row]]
id=5
name='skill.owner_ward'
caster='familiar'
page=0
aim='target'
affects='owner'
range=10
familiar_kinds=[1]
[[row]]
id=6
name='skill.other_kind'
caster='familiar'
page=0
aim='self'
affects='self'
familiar_kinds=[2]
[[row]]
id=7
name='skill.too_costly'
caster='familiar'
page=0
aim='self'
affects='self'
mp_cost=21
[[row]]
id=8
name='skill.short_cast'
caster='familiar'
page=0
aim='target'
affects='enemies'
range=1
[[row]]
id=11
name='skill.costly_health'
caster='familiar'
page=0
aim='self'
affects='self'
hp_cost=128
"
    );
    let effects = format!("{EFFECTS}\n[[row]]\nskill=5\norder=0\nkind='status'\nstatus=1\nduration=5");
    let hz = 10;
    let world = start_hz(
        &[
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", COMBAT),
            ("tables/skills.toml", &skills),
            ("tables/skill_effects.toml", &effects),
            (
                "tables/statuses.toml",
                "[[row]]\nid=1\nkey='owner_ward'\nvisible=true\ncancellable='always'",
            ),
            (
                "profile/rules/companion_test.luau",
                "return { hit_chance=function() return 'normal' end, damage=function() return {hp=10,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end, experience=function(_, _, entries) return {{player=entries[1].id, amount=650}} end }",
            ),
        ],
        hz,
    )
    .await;
    let hz = u64::from(hz);
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![worn(700, 600)]),
    )
    .await;
    record(&world, id, 700, 1, "Flint", |_| ()).await;
    let (mut bot, owner_entity, _) = world.join("Keeper", id).await;
    bot.familiar_cast(skill(1, 4)).unwrap();
    let refused = failure(&mut bot, 1, SkillCode::NotAllowed, Some("familiars.none")).await;
    // FMS-052: with none summoned the failure is the owner's own, so `SkillFailed.caster` is absent.
    assert_eq!(refused.caster, None);
    let pet = summon(&mut bot, 3, 1).await;
    assert_stats(&pet, 1, 100, 12);
    cast_failure(
        &mut bot,
        4,
        1,
        None,
        SkillCode::NotAllowed,
        Some("familiars.not_familiar_skill"),
    )
    .await;
    cast_failure(&mut bot, 5, 4, None, SkillCode::NotKnown, None).await;
    cast_failure(&mut bot, 6, 6, None, SkillCode::NotKnown, None).await;
    cast_failure(&mut bot, 7, 7, None, SkillCode::NoMp, None).await;
    cast_failure(&mut bot, 8, 8, None, SkillCode::NoTarget, None).await;
    let target = spawn(&world, 2, [7.0, 0.0, 4.0]).await;
    cast_failure(&mut bot, 9, 8, Some(target), SkillCode::TooFar, None).await;
    bot.familiar_cast(skill(10, 5)).unwrap();
    let ward = message(&mut bot, |message| match message {
        ServerMessage::StatusUpdate(update) if update.set.iter().any(|entry| entry.status == 1) => {
            Some(update)
        }
        ServerMessage::SkillFailed(failure) if failure.seq == Some(10) => {
            panic!("owner buff failed: {failure:?}")
        }
        _ => None,
    })
    .await;
    assert_eq!(ward.set[0].status, 1);
    run(&world, Command::FaintNpc(pet.id)).await;
    cast_failure(&mut bot, 11, 5, None, SkillCode::Stunned, None).await;
    gm_as(&mut bot, "familiarfeed 0", true).await;
    cast_failure(&mut bot, 12, 5, None, SkillCode::State, Some("familiars.hungry")).await;
    gm_as(&mut bot, "familiarfeed 100", true).await;
    ticks(&world, hz * 10).await;

    let enemy = spawn(&world, 2, [5.0, 0.0, 4.0]).await;
    run(
        &world,
        Command::Strike {
            attacker: pet.id,
            target: enemy,
        },
    )
    .await;
    match run(&world, Command::Inspect(enemy)).await {
        Reply::Npc { damage, .. } => assert_eq!(damage.get(&id), Some(&10)),
        reply => panic!("unexpected NPC snapshot: {reply:?}"),
    }
    run(&world, Command::Kill(enemy)).await;
    assert_eq!(progress(&mut bot, pet.id).await.change, 65);
    run(&world, Command::Kill(pet.id)).await;
    let loss = progress(&mut bot, pet.id).await;
    assert_eq!((loss.level, loss.change, loss.progress), (1, -5, 6000));
    let gone = wait_gone(&mut bot, CompanionGoneReason::Died).await;
    assert_eq!(gone.id, pet.id);
    let saved = stored(&world, id).await;
    assert_eq!((saved[0].experience, saved[0].hp), (60, 0));
    bot.skill_cast(skill(13, 1)).unwrap();
    failure(&mut bot, 13, SkillCode::NotAllowed, Some("familiars.resting")).await;
    ticks(&world, hz * 30).await;
    gm_as(&mut bot, "familiarlevel 10", true).await;
    assert_stats(&summon(&mut bot, 14, 1).await, 10, 106, 18);
    gm_as(&mut bot, "companiondismiss", true).await;
    gm_as(&mut bot, "familiarlevel 40", true).await;
    assert_stats(&summon(&mut bot, 15, 1).await, 40, 127, 39);
    cast_failure(&mut bot, 16, 11, None, SkillCode::NoHp, None).await;
    cast_failure(&mut bot, 17, 4, None, SkillCode::NoItem, None).await;
    assert_ne!(owner_entity, pet.id);
    world.end().await;
}

/// The messages a GM command sends before its answer, which must be `ok`.
async fn before_answer(bot: &mut Bot, line: &str) -> Vec<ServerMessage> {
    bot.gm_command(line).unwrap();
    let mut seen = Vec::new();
    message(bot, |message| match message {
        ServerMessage::GmResult(reply) => {
            assert!(reply.ok, "{line}: {reply:?}");
            Some(())
        }
        other => {
            seen.push(other);
            None
        }
    })
    .await;
    seen
}

/// FMS-130 and FMS-062: `familiarlevel` on the summoned familiar reaches its owner as a gained level does, before
/// the command's answer: `FamiliarProgress` with the set level, progress 0 (experience 0) and that level's stats,
/// with no experience change and no level-up mark, and `LevelChange` for the companion. `familiarfeed` sends no
/// `FamiliarProgress`.
#[tokio::test]
async fn fms_130_062_gm_level_sends_the_familiar_progress() {
    let _timed = Timed::start("fms_130_062");
    let world = start_hz(
        &[
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", COMBAT),
        ],
        10,
    )
    .await;
    const SERIAL: u64 = 700;
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![worn(SERIAL, 600)]),
    )
    .await;
    record(&world, id, SERIAL, 1, "Penny", |_| ()).await;
    let (mut bot, _, _) = world.join("Keeper", id).await;
    let pet = summon(&mut bot, 1, 1).await;
    assert_stats(&pet, 1, 100, 12);
    let progress_of = |messages: &[ServerMessage]| {
        messages
            .iter()
            .filter_map(|message| match message {
                ServerMessage::FamiliarProgress(progress) if progress.id == pet.id => Some(progress.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let sent = before_answer(&mut bot, "familiarlevel 10").await;
    let progress = progress_of(&sent);
    assert_eq!(progress.len(), 1, "{sent:?}");
    let progress = &progress[0];
    assert_eq!(
        (
            progress.level,
            progress.progress,
            progress.change,
            progress.levelled,
            progress.attack,
            progress.defence,
            progress.resists.as_slice()
        ),
        (10, 0, 0, false, 18, 7, &[2, 4][..])
    );
    assert!(
        sent.iter()
            .any(|message| matches!(message, ServerMessage::LevelChange(change)
                if change.id == pet.id && change.level == 10)),
        "{sent:?}"
    );
    // Back down to level 1: the stats follow.
    let sent = before_answer(&mut bot, "familiarlevel 1").await;
    let lowered: Vec<_> = progress_of(&sent)
        .iter()
        .map(|progress| (progress.level, progress.attack, progress.change))
        .collect();
    assert_eq!(lowered, [(1, 12, 0)], "{sent:?}");
    let sent = before_answer(&mut bot, "familiarfeed 50").await;
    assert!(progress_of(&sent).is_empty(), "{sent:?}");
    world.end().await;
}

/// FMS-060: the owner's kill experience gives 10 % to a summoned, fed familiar within the leash,
/// and nothing to a hungry (FMS-071) or distant one. FMS-061: levels carry the rest over and stop
/// at `level_max`, where experience stays one below the next level. FMS-062: each gain sends
/// `FamiliarProgress` and a level `LevelChange` for the companion. FMS-070: satiety falls 0.5 % at
/// the end of each summoned minute. FMS-072: feeding refuses no familiar, non-food and a full
/// familiar with the current satiety, and otherwise consumes one item and adds the lesser of its
/// value and what is missing, with `CompanionVitals` before the result. FMS-013: progress is
/// written within `familiars.flush` (60 s) and at dismissal.
#[tokio::test]
async fn fms_013_060_072_kill_share_levels_hunger_distance_decay_and_feeding() {
    let _timed = Timed::start("fms_060_072");
    let hz = 10;
    let world = start_hz(
        &[
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", COMBAT),
            (
                "profile/rules/companion_progress.luau",
                "return { hit_chance=function() return 'normal' end, damage=function() return {hp=10,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end, experience=function(victim, _, entries) return {{player=entries[1].id, amount=if victim.template.id==3 then 2000000 else 650}} end }",
            ),
        ],
        hz,
    )
    .await;
    let hz = u64::from(hz);
    const SERIAL: u64 = 700;
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![
            worn(SERIAL, 600),
            instance(1, 7, 992, 603, 2),
            instance(1, 8, 993, 604, 1),
        ]),
    )
    .await;
    record(&world, id, SERIAL, 1, "Penny", |_| ()).await;
    let (mut bot, entity, _) = world.join("Keeper", id).await;
    feed_denied(&mut bot, 1, 7, 992, "familiars.none", 0).await;
    let pet = summon(&mut bot, 3, 1).await;
    feed_denied(&mut bot, 4, 8, 993, "familiars.not_food", 10000).await;
    feed_denied(&mut bot, 5, 7, 992, "familiars.full", 10000).await;
    ticks(&world, hz * 60 - 1).await;
    assert!(gm_as(&mut bot, "familiar", true).await.text.contains("100.00%"));
    ticks(&world, 1).await;
    assert!(gm_as(&mut bot, "familiar", true).await.text.contains("99.50%"));

    kill_with_credit(&world, entity, 2).await;
    let first = progress(&mut bot, pet.id).await;
    assert_eq!(
        (first.level, first.progress, first.change, first.levelled),
        (1, 6500, 65, false)
    );
    // Progress reaches storage within the flush interval.
    ticks(&world, hz * 60).await;
    let saved = stored(&world, id).await;
    assert_eq!((saved[0].level, saved[0].experience), (1, 65));

    kill_with_credit(&world, entity, 2).await;
    let mut levelled = None;
    let mut next = None;
    message(&mut bot, |message| {
        match message {
            ServerMessage::FamiliarProgress(progress) if progress.id == pet.id => next = Some(progress),
            ServerMessage::LevelChange(change) if change.id == pet.id => levelled = Some(change.level),
            _ => {}
        }
        (next.is_some() && levelled.is_some()).then_some(())
    })
    .await;
    let next = next.unwrap();
    assert_eq!(
        (next.level, next.progress, next.change, next.levelled),
        (2, 750, 65, true)
    );
    assert_eq!(levelled, Some(2));
    assert_eq!(
        stored(&world, id).await[0].level,
        2,
        "a level change is written at once"
    );

    gm_as(&mut bot, "familiarfeed 0", true).await;
    kill_with_credit(&world, entity, 2).await;
    assert!(
        gm_as(&mut bot, "familiar", true)
            .await
            .text
            .contains("experience 30")
    );
    gm_as(&mut bot, "familiarfeed 50", true).await;
    run(&world, Command::MoveNpc(pet.id, [75.0, 0.0, 4.0])).await;
    kill_with_credit(&world, entity, 2).await;
    assert!(
        gm_as(&mut bot, "familiar", true)
            .await
            .text
            .contains("experience 30")
    );
    run(&world, Command::MoveNpc(pet.id, [4.0, 0.0, 2.0])).await;
    gm_as(&mut bot, "familiarlevel 40", true).await;
    kill_with_credit(&world, entity, 3).await;
    let capped = progress(&mut bot, pet.id).await;
    assert_eq!(
        (capped.level, capped.change, capped.levelled),
        (40, 159999, false)
    );
    kill_with_credit(&world, entity, 2).await;
    assert!(
        gm_as(&mut bot, "familiar", true)
            .await
            .text
            .contains("experience 159999")
    );

    // From 9,990, food worth 50 gains 10: one item used, the vitals, then the result.
    gm_as(&mut bot, "familiarfeed 99.9", true).await;
    bot.familiar_feed(FamiliarFeed {
        seq: 6,
        at: Pos { area: 1, index: 7 },
        serial: 992,
    })
    .unwrap();
    let used = message(&mut bot, |message| match message {
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Use => Some(update),
        ServerMessage::FamiliarFeedResult(result) if result.seq == 6 => {
            panic!("feed result preceded its use: {result:?}")
        }
        _ => None,
    })
    .await;
    let left: Vec<_> = used
        .changes
        .iter()
        .filter_map(|change| change.inst.as_ref().map(|item| (item.serial, item.count)))
        .collect();
    assert_eq!(left, [(992, 1)], "the refusals consumed nothing; the feed one");
    // The feed's vitals fall inside the GM feed's 250 ms window (MSG-097): the zone sends them,
    // and then the reply (MSG-093), when the window ends.
    ticks(&world, hz.div_ceil(4)).await;
    message(&mut bot, |message| match message {
        ServerMessage::CompanionVitals(vitals) if vitals.satiety == Some(10000) => Some(vitals),
        ServerMessage::FamiliarFeedResult(result) if result.seq == 6 => {
            panic!("feed result preceded vitals: {result:?}")
        }
        _ => None,
    })
    .await;
    let fed = feed_result(&mut bot, 6).await;
    assert_eq!((fed.code, fed.gain, fed.satiety), (ItemCode::Ok, 10, 10000));
    bot.skill_cast(skill(7, 2)).unwrap();
    wait_gone(&mut bot, CompanionGoneReason::Dismissed).await;
    let record = stored(&world, id)
        .await
        .into_iter()
        .find(|row| row.serial == SERIAL)
        .unwrap();
    assert_eq!(
        (record.level, record.experience, record.satiety),
        (40, 159999, 10000)
    );
    world.end().await;
}

/// FMS-140: the scripted familiar rules replace their defaults. `familiar_experience(record, gain)`
/// gets the level-1 record and the owner's 650 as numbers, and its answer (2 × gain + level = 1,301)
/// is the familiar's gain; `familiar_experience_next(kind, level)` (1,000 × level) sets the levels
/// (FMS-061: 1,301 makes level 2 with 301 over) and the progress (301 of 2,000 = 15.05 %, FMS-062);
/// `familiar_death_loss(record)` (7) is the death's loss (FMS-055), stored with the record.
#[tokio::test]
async fn fms_140_a_the_familiar_rules_set_the_gain_the_levels_and_the_death_loss() {
    let _timed = Timed::start("fms_140_a");
    let hz = 10;
    let world = start_hz(
        &[
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", COMBAT),
            (
                "profile/rules/familiar_rules.luau",
                "return { hit_chance=function() return 'normal' end, \
                 damage=function() return {hp=10,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end, \
                 experience=function(_, _, entries) return {{player=entries[1].id, amount=650}} end, \
                 familiar_experience=function(record, gain) return 2 * gain + record.level end, \
                 familiar_experience_next=function(kind, level) return 1000 * level end, \
                 familiar_death_loss=function(record) return 7 end }",
            ),
        ],
        hz,
    )
    .await;
    const SERIAL: u64 = 700;
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![worn(SERIAL, 600)]),
    )
    .await;
    record(&world, id, SERIAL, 1, "Penny", |_| ()).await;
    let (mut bot, entity, _) = world.join("Keeper", id).await;
    let pet = summon(&mut bot, 1, 1).await;
    kill_with_credit(&world, entity, 2).await;
    let gained = progress(&mut bot, pet.id).await;
    assert_eq!(
        (gained.level, gained.change, gained.levelled, gained.progress),
        (2, 1301, true, 1505)
    );
    let saved = stored(&world, id).await;
    assert_eq!((saved[0].level, saved[0].experience), (2, 301));

    run(&world, Command::Kill(pet.id)).await;
    let lost = progress(&mut bot, pet.id).await;
    assert_eq!(
        (lost.level, lost.change, lost.levelled, lost.progress),
        (2, -7, false, 1470)
    );
    wait_gone(&mut bot, CompanionGoneReason::Died).await;
    let saved = stored(&world, id).await;
    assert_eq!((saved[0].level, saved[0].experience, saved[0].hp), (2, 294, 0));
    world.end().await;
}

/// FMS-060 to FMS-062 at their edges, with the default rules (gain 10 %, next 100 × level²) and a
/// `level_max` of 2: a gain reaching exactly the next value adds the level with nothing over; a gain
/// that adds no level reports the experience it added, not the total; a familiar exactly `leash`
/// (40 m) from its owner is within the leash and gains; at `level_max` the experience stops one below
/// the next value and the gain reports what was added; a gain that changes nothing sends nothing.
#[tokio::test]
async fn fms_060_061_062_a_exact_level_steps_leash_edge_and_the_cap() {
    let _timed = Timed::start("fms_060_062_a");
    let kinds = KINDS.replacen("level_max=40", "level_max=2", 1);
    let world = start_hz(
        &[
            ("tables/companion_kinds.toml", &kinds),
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", COMBAT),
            (
                "profile/rules/companion_edges.luau",
                "return { hit_chance=function() return 'normal' end, \
                 damage=function() return {hp=10,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end, \
                 experience=function(victim, _, entries) return {{player=entries[1].id, \
                 amount=if victim.template.id==3 then 300 else 1000}} end }",
            ),
        ],
        10,
    )
    .await;
    const SERIAL: u64 = 700;
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![worn(SERIAL, 600)]),
    )
    .await;
    record(&world, id, SERIAL, 1, "Penny", |_| ()).await;
    let (mut bot, entity, _) = world.join("Keeper", id).await;
    let pet = summon(&mut bot, 1, 1).await;
    let mut gain = async |template: u32| {
        kill_with_credit(&world, entity, template).await;
        let report = progress(&mut bot, pet.id).await;
        (report.level, report.change, report.levelled, report.progress)
    };
    // 100 reaches level 1's next value exactly: level 2 with 0 over (next 400).
    assert_eq!(gain(2).await, (2, 100, true, 0));
    // Within a level the change is the gain: 30 twice.
    assert_eq!(gain(3).await, (2, 30, false, 750));
    assert_eq!(gain(3).await, (2, 30, false, 1500));
    // Exactly the leash away: still within it.
    run(&world, Command::MoveNpc(pet.id, [44.0, 0.0, 4.0])).await;
    assert_eq!(gain(3).await, (2, 30, false, 2250));
    run(&world, Command::MoveNpc(pet.id, [4.0, 0.0, 2.0])).await;
    // At level_max: 190, 290, 390, then capped at 399 (a change of 9).
    for progress in [4750, 7250, 9750] {
        assert_eq!(gain(2).await, (2, 100, false, progress));
    }
    assert_eq!(gain(2).await, (2, 9, false, 9975));
    // Capped already: the gain changes nothing and nothing is sent.
    session_barrier(&mut bot, |_| false).await;
    kill_with_credit(&world, entity, 2).await;
    session_barrier(&mut bot, |message| {
        matches!(
            message,
            ServerMessage::FamiliarProgress(_) | ServerMessage::LevelChange(_)
        )
    })
    .await;
    assert!(
        gm_as(&mut bot, "familiar", true)
            .await
            .text
            .contains("experience 399")
    );
    world.end().await;
}

/// FMS-013 and FMS-070 with `familiars.flush` 25 s, apart from the satiety minute: progress (the
/// experience of a kill, `has_contents` false with empty places) is written at 25 s, before any
/// minute ends; satiety falls once at the end of each summoned minute (60 s and 120 s, not between),
/// and only a minute's fall sends the owner its record. With its places empty the item stays free
/// to destroy (ISV-032).
#[tokio::test]
async fn fms_013_070_progress_flushes_on_its_own_interval_and_satiety_on_the_minute() {
    let _timed = Timed::start("fms_013_070_flush");
    let hz = 10;
    let world = start_hz(
        &[
            ("profile/world/companions.toml", "[familiars]\nflush=25"),
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", COMBAT),
            (
                "profile/rules/companion_flush.luau",
                "return { hit_chance=function() return 'normal' end, damage=function() return {hp=10,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end, experience=function(_, _, entries) return {{player=entries[1].id, amount=650}} end }",
            ),
        ],
        hz,
    )
    .await;
    let hz = u64::from(hz);
    const SERIAL: u64 = 700;
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![worn(SERIAL, 600)]),
    )
    .await;
    record(&world, id, SERIAL, 1, "Penny", |_| ()).await;
    let (mut bot, entity, _) = world.join("Keeper", id).await;
    let pet = summon(&mut bot, 3, 1).await;
    kill_with_credit(&world, entity, 2).await;
    assert_eq!(progress(&mut bot, pet.id).await.change, 65);
    ticks(&world, hz * 25 - 1).await;
    assert_eq!(stored(&world, id).await[0].experience, 0);
    ticks(&world, 1).await;
    let flushed = &stored(&world, id).await[0];
    assert_eq!(
        (flushed.experience, flushed.satiety, flushed.has_contents),
        (65, 10_000, false)
    );
    session_barrier(&mut bot, |_| false).await;
    let record_sent = |message: &ServerMessage| {
        matches!(message, ServerMessage::FamiliarRecords(records)
            if records.records.iter().any(|record| record.serial == SERIAL))
    };
    ticks(&world, hz * 35 - 1).await;
    session_barrier(&mut bot, record_sent).await;
    assert!(gm_as(&mut bot, "familiar", true).await.text.contains("100.00%"));
    ticks(&world, 1).await;
    message(&mut bot, |message| record_sent(&message).then_some(())).await;
    assert!(gm_as(&mut bot, "familiar", true).await.text.contains("99.50%"));
    ticks(&world, hz * 60 - 1).await;
    assert!(gm_as(&mut bot, "familiar", true).await.text.contains("99.50%"));
    ticks(&world, 1).await;
    assert!(gm_as(&mut bot, "familiar", true).await.text.contains("99.00%"));
    // Each flush kept `has_contents` false (empty places): taken off before the next tick, the
    // familiar item may be destroyed (ISV-032 refuses only one with contents).
    move_between(&mut bot, 10, (0, 1), (1, 3), SERIAL, ItemCode::Ok).await;
    bot.destroy_item(ItemDestroy {
        seq: 11,
        at: Pos { area: 1, index: 3 },
        serial: SERIAL,
        count: 0,
    })
    .unwrap();
    let destroyed = item_result(&mut bot, 11).await;
    assert_eq!(destroyed.code, ItemCode::Ok, "{destroyed:?}");
    world.end().await;
}
