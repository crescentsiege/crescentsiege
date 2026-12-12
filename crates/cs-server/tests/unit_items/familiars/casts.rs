//! specs/47 §5.1: familiar casts. A port of the in-process part of the socket test
//! `sks_087_familiar_cooldowns_follow_the_serial_and_clear_at_restart`, with SKS-088's item order,
//! and its restart on `Harness::start_restartable`.

use cs_bot::Bot;
use cs_bot::proto::*;
use cs_server::server::CombatTestCommand as Command;
use cs_storage::GmLevel;

use super::super::{NO_REGEN, Timed, instance, message, session_barrier, zone_barrier};
use super::kit::*;

/// A familiar spell that only costs one supply (604), with no cooldown.
const SUPPLY_SPELL: &str = "
[[row]]
id=5
name='skill.familiar_supply'
caster='familiar'
page=0
aim='self'
affects='self'
item=604
item_count=1
";

/// The familiar `SkillFire` of request `seq` and every `InventoryUpdate` sent from the request up
/// to a zone round trip after the fire, as (area, index, count left) per changed place.
async fn fired_and_paid(bot: &mut Bot, seq: u16, owner: EntityId) -> (SkillFire, Vec<(u8, u16, u32)>) {
    let mut paid = Vec::new();
    let mut collect = |update: InventoryUpdate| {
        paid.extend(update.changes.into_iter().map(|change| {
            (
                change.pos.area,
                change.pos.index,
                change.inst.map_or(0, |inst| inst.count),
            )
        }));
    };
    let fired = message(bot, |message| match message {
        ServerMessage::SkillFire(fired) if fired.seq == Some(seq) => Some(fired),
        ServerMessage::SkillFailed(failure) if failure.seq == Some(seq) => panic!("{failure:?}"),
        ServerMessage::InventoryUpdate(update) => {
            collect(update);
            None
        }
        _ => None,
    })
    .await;
    bot.target_hp(owner).unwrap();
    message(bot, |message| match message {
        ServerMessage::InventoryUpdate(update) => {
            collect(update);
            None
        }
        ServerMessage::TargetHp(reply) if reply.id == owner => Some(()),
        _ => None,
    })
    .await;
    (fired, paid)
}

/// SKS-087: a familiar's cooldowns are its own, kept for its serial: a dismissal and a new summon
/// of the same familiar keep them, and the owner's `Cooldowns` carries them again on that summon.
/// SKS-088: the cast's item comes from the familiar places first, then from the owner's carried
/// areas. SKS-086: the owner, at level 3, knows neither spell; the familiar casts both. SKS-089: the
/// replies name the familiar as `caster`, with the request's `seq`; the owner's own have none.
#[tokio::test]
async fn sks_087_088_089_familiar_cooldowns_follow_the_serial_and_items_come_from_places_first() {
    let _timed = Timed::start("sks_087_088");
    let skills = format!("{}{SUPPLY_SPELL}", SKILLS.replace("cooldown=30", "cooldown=600"));
    let world = start(&[
        ("profile/rules/regen.luau", NO_REGEN),
        ("tables/skills.toml", &skills),
    ])
    .await;
    const SERIAL: u64 = 700;
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![
            worn(SERIAL, 600),
            instance(1, 4, 81, 604, 3),
            instance(1, 5, 82, 604, 2),
        ]),
    )
    .await;
    record(&world, id, SERIAL, 1, "Swift", |record| record.level = 11).await;
    let (mut bot, owner_entity, _) = world.join("Keeper", id).await;
    let pet = summon(&mut bot, 1, 1).await;

    // Places empty: the owner's bag pays.
    bot.familiar_cast(skill(2, 5)).unwrap();
    let (fired, paid) = fired_and_paid(&mut bot, 2, owner_entity).await;
    assert_eq!((fired.caster, fired.seq, fired.skill), (pet.id, Some(2), 5));
    assert_eq!(paid, [(1, 4, 2)]);

    // A supply in the places pays first.
    move_between(&mut bot, 3, (1, 5), (5, 0), 82, ItemCode::Ok).await;
    bot.familiar_cast(skill(4, 5)).unwrap();
    let (_, paid) = fired_and_paid(&mut bot, 4, owner_entity).await;
    assert_eq!(paid, [(5, 0, 1)]);

    // The level-10 spell starts a ten-minute cooldown on this familiar.
    bot.familiar_cast(skill(5, 4)).unwrap();
    fired_and_paid(&mut bot, 5, owner_entity).await;
    bot.familiar_cast(skill(6, 4)).unwrap();
    let refused = failure(&mut bot, 6, SkillCode::Cooldown, None).await;
    assert_eq!(refused.caster, Some(pet.id));
    // The owner's own refusal has no `caster`.
    bot.skill_cast(skill(10, u32::MAX)).unwrap();
    assert_eq!(failure(&mut bot, 10, SkillCode::Unknown, None).await.caster, None);

    // Dismissed and summoned again, the same serial still carries it, and the owner is told.
    bot.skill_cast(skill(7, 2)).unwrap();
    let gone = wait_gone(&mut bot, CompanionGoneReason::Dismissed).await;
    assert_eq!(gone.serial, Some(SERIAL));
    bot.skill_cast(skill(8, 1)).unwrap();
    let again = message(&mut bot, |message| match message {
        ServerMessage::CompanionInfo(info) => Some(info),
        _ => None,
    })
    .await;
    assert_eq!(again.serial, Some(SERIAL));
    let cooldowns = message(&mut bot, |message| match message {
        ServerMessage::Cooldowns(cooldowns) => Some(cooldowns),
        _ => None,
    })
    .await;
    assert!(!cooldowns.full);
    assert!(
        cooldowns
            .entries
            .iter()
            .any(|entry| entry.key == CooldownKey::Skill && entry.id == 4 && entry.remaining > 500.0),
        "{cooldowns:?}"
    );
    bot.familiar_cast(skill(9, 4)).unwrap();
    let refused = failure(&mut bot, 9, SkillCode::Cooldown, None).await;
    assert_eq!(refused.caster, Some(again.id));
    zone_barrier(&mut bot, owner_entity, |message| {
        matches!(message, ServerMessage::SkillFire(_))
    })
    .await;
    world.end().await;
}

/// SKS-088 / FMS-090: the familiar places are the companion area's places, `size` of them while the
/// familiar is summoned (ISV-011). A stored supply at an index at or above that size is neither
/// counted nor taken: the owner's bag pays, and once it is empty the cast is refused `no_item`.
#[tokio::test]
async fn sks_088_familiar_cast_item_skips_places_beyond_the_area_size() {
    let _timed = Timed::start("sks_088_size");
    let skills = format!("{SKILLS}{SUPPLY_SPELL}");
    let world = start(&[
        ("profile/rules/regen.luau", NO_REGEN),
        ("tables/skills.toml", &skills),
    ])
    .await;
    const SERIAL: u64 = 700;
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![worn(SERIAL, 600), instance(1, 4, 81, 604, 1)]),
    )
    .await;
    // The kit's companion area has size 3, so index 3 is not one of its places.
    record_with_places(
        &world,
        id,
        SERIAL,
        1,
        "Swift",
        Some(vec![instance(5, 3, 83, 604, 2)]),
        |record| {
            record.level = 11;
            record.has_contents = true;
        },
    )
    .await;
    let (mut bot, owner_entity, _) = world.join("Keeper", id).await;
    summon(&mut bot, 1, 1).await;

    bot.familiar_cast(skill(2, 5)).unwrap();
    let (_, paid) = fired_and_paid(&mut bot, 2, owner_entity).await;
    assert_eq!(paid, [(1, 4, 0)]);

    bot.familiar_cast(skill(3, 5)).unwrap();
    failure(&mut bot, 3, SkillCode::NoItem, None).await;
    world.end().await;
}

/// SKS-087: a familiar's cooldowns are kept for its serial only while the server runs. After a
/// restart on the same database and clocks (so the ten-minute cooldown would still be running)
/// the same familiar, summoned again, casts the spell at once.
#[tokio::test]
async fn sks_087_familiar_cooldowns_clear_at_a_server_restart() {
    let _timed = Timed::start("sks_087_restart");
    let skills = SKILLS.replace("cooldown=30", "cooldown=600");
    let world = start_restartable(&[
        ("profile/rules/regen.luau", NO_REGEN),
        ("tables/skills.toml", &skills),
    ])
    .await;
    const SERIAL: u64 = 700;
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![worn(SERIAL, 600), instance(1, 4, 81, 604, 3)]),
    )
    .await;
    record(&world, id, SERIAL, 1, "Swift", |record| record.level = 11).await;

    let (mut bot, owner_entity, _) = world.join("Keeper", id).await;
    let pet = summon(&mut bot, 1, 1).await;
    assert_eq!(pet.serial, Some(SERIAL));
    bot.familiar_cast(skill(2, 4)).unwrap();
    fired_and_paid(&mut bot, 2, owner_entity).await;
    bot.familiar_cast(skill(3, 4)).unwrap();
    failure(&mut bot, 3, SkillCode::Cooldown, None).await;
    drop(bot);

    let world = world.restart().await;
    let (mut bot, owner_entity, _) = world.join("Keeper", id).await;
    let pet = summon(&mut bot, 1, 1).await;
    assert_eq!(pet.serial, Some(SERIAL));
    bot.familiar_cast(skill(2, 4)).unwrap();
    let (fired, paid) = fired_and_paid(&mut bot, 2, owner_entity).await;
    assert_eq!((fired.caster, fired.skill), (pet.id, 4));
    // The bag kept what the first server saved: one of three supplies paid before the restart.
    assert_eq!(paid, [(1, 4, 1)]);
    world.end().await;
}

/// A familiar `owner` spell with a slow projectile (4 m/s, range 5) and no cost.
const OWNER_MEND: &str = "
[[row]]
id=5
name='skill.owner_mend'
caster='familiar'
page=0
aim='target'
affects='owner'
range=5
flight_speed=4.0
";

/// The `SkillFire` of the familiar cast `seq`; panics on its refusal.
async fn fired(bot: &mut Bot, seq: u16) -> SkillFire {
    message(bot, |message| match message {
        ServerMessage::SkillFire(fired) if fired.seq == Some(seq) => Some(fired),
        ServerMessage::SkillFailed(failure) if failure.seq == Some(seq) => panic!("{failure:?}"),
        _ => None,
    })
    .await
}

/// FMS-052, SKS-032: an `owner` effect (`affects` `owner`) hits the owner only while it is in range
/// of the familiar and alive when the effect lands, not only when the cast fires. A projectile
/// that lands while both stay put hits the owner; one whose familiar is moved out of range
/// (under `companions.leash`) before it lands, and one whose owner dies before it lands (the
/// familiar kept, `familiars.dismiss_on_owner_death` false), hit nobody.
#[tokio::test]
async fn fms_052_an_owner_effect_lands_only_on_a_living_owner_in_range() {
    let _timed = Timed::start("fms_052_owner_landing");
    let skills = format!("{SKILLS}{OWNER_MEND}");
    let world = start(&[
        ("profile/rules/regen.luau", NO_REGEN),
        (
            "profile/world/companions.toml",
            "[familiars]\ndismiss_on_owner_death=false",
        ),
        ("tables/skills.toml", &skills),
        (
            "tables/skill_effects.toml",
            &format!("{EFFECTS}\n[[row]]\nskill=5\norder=0\nkind='status'\nstatus=1\nduration=5"),
        ),
        (
            "tables/statuses.toml",
            "[[row]]\nid=1\nkey='owner_mend'\nvisible=true\ncancellable='always'",
        ),
    ])
    .await;
    const SERIAL: u64 = 700;
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Player,
        holding(vec![worn(SERIAL, 600)]),
    )
    .await;
    record(&world, id, SERIAL, 1, "Swift", |_| ()).await;
    let (mut bot, owner_entity, _) = world.join("Keeper", id).await;
    let pet = summon(&mut bot, 1, 1).await;
    // The owner stands at (4, 0, 4); 2 m away the projectile flies for half a second (10 ticks).
    let near = [6.0, 0.0, 4.0];
    let hits_owner = |message: &ServerMessage| {
        matches!(message, ServerMessage::SkillEffect(effect)
            if effect.entries.iter().any(|hit| hit.target == owner_entity))
    };

    // Both stay put: it lands on the owner.
    run(&world, Command::MoveNpc(pet.id, near)).await;
    bot.familiar_cast(skill(2, 5)).unwrap();
    let cast = fired(&mut bot, 2).await.cast;
    ticks(&world, 20).await;
    let landed = message(&mut bot, |message| match message {
        ServerMessage::SkillEffect(effect) if effect.cast == cast => Some(effect),
        _ => None,
    })
    .await;
    let targets: Vec<_> = landed.entries.iter().map(|hit| hit.target).collect();
    assert_eq!(targets, [owner_entity]);

    // The familiar is 26 m away (beyond the 5 m range, within the 40 m leash) when it lands.
    run(&world, Command::MoveNpc(pet.id, near)).await;
    bot.familiar_cast(skill(3, 5)).unwrap();
    fired(&mut bot, 3).await;
    run(&world, Command::MoveNpc(pet.id, [30.0, 0.0, 4.0])).await;
    ticks(&world, 20).await;
    zone_barrier(&mut bot, owner_entity, hits_owner).await;

    // The owner is dead when it lands.
    run(&world, Command::MoveNpc(pet.id, near)).await;
    bot.familiar_cast(skill(4, 5)).unwrap();
    fired(&mut bot, 4).await;
    run(&world, Command::Kill(owner_entity)).await;
    ticks(&world, 20).await;
    // A dead owner's `TargetHp` goes unanswered: a session round trip after the ticks instead.
    session_barrier(&mut bot, hits_owner).await;
    world.end().await;
}
