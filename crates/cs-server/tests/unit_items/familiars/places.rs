//! specs/4C §10 with §3, §6 and §8: the familiar places across summons, what their items do, and
//! a familiar's own cooldowns. Ports of the socket tests
//! `t_fms_03_06_07_09_familiar_lifecycle_food_places_and_cast_cooldown` and
//! `t_fms_09_places_reopen_with_serial_bound_contents_after_server_restart`.

use cs_bot::proto::*;
use cs_storage::GmLevel;

use super::super::{NO_REGEN, Timed, instance, message};
use super::kit::*;

/// FMS-012: the login's full record list. FMS-020: a summon without a worn familiar and with the
/// same one out is refused. FMS-090: the places open (size 3) with the summon, before its
/// `CompanionInfo`, and close (size 0) at dismissal; their per-place condition and the one-per-
/// category rule refuse wrong moves. FMS-091 and FMS-052: the skill item comes from the places
/// first, the cast spends the familiar's mp, and its cooldown stays with the serial across a
/// dismissal. FMS-043: removing the last supply drops `loot` to `protect` with
/// `CompanionStanceChanged { supply }` before the move's result. FMS-011: a familiar item with
/// filled places is not destroyed (`familiars.not_empty`); destroying it once empty deletes its
/// record. FMS-072: feeding from 9,990 gains 10.
#[tokio::test]
async fn fms_011_043_052_090_091_places_casts_cooldown_and_supply_fallback() {
    let _timed = Timed::start("fms_090_091");
    // WLD-078 would regenerate the cast's mp before MSG-097 lets its vitals out.
    let world = start(&[("profile/rules/regen.luau", NO_REGEN)]).await;
    const SERIAL: u64 = 700;
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![
            instance(1, 0, SERIAL, 600, 1),
            instance(1, 4, 80, 603, 2),
            instance(1, 5, 81, 604, 2),
            instance(1, 6, 82, 604, 2),
            instance(1, 7, 83, 605, 2),
        ]),
    )
    .await;
    record(&world, id, SERIAL, 1, "Swift", |_| ()).await;
    let (mut bot, entity, entry) = world.join("Keeper", id).await;
    assert!(
        matches!(entry.companion_state.first(), Some(ServerMessage::FamiliarRecords(records))
            if records.full && records.records.iter().any(|record| record.serial == SERIAL && record.name == "Swift")),
        "{:?}",
        entry.companion_state
    );
    bot.skill_cast(skill(1, 1)).unwrap();
    failure(&mut bot, 1, SkillCode::NotAllowed, Some("familiars.none_worn")).await;
    equip(&mut bot, 2, (1, 0), SERIAL).await;
    gm_as(&mut bot, "familiarlevel 11", true).await;
    gm_as(&mut bot, "familiarfeed 99.9", true).await;
    bot.skill_cast(skill(3, 1)).unwrap();
    let spawn = message(&mut bot, |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.companion.is_some() => Some(spawn),
        _ => None,
    })
    .await;
    assert_eq!(spawn.companion.unwrap().owner, entity);
    assert_eq!(places_size(&companion_places(&mut bot).await), Some(3));
    let info = info(&mut bot).await;
    assert_eq!(
        (info.name.as_str(), info.level, info.hp_max, info.attack),
        ("Swift", 11, 107, 19)
    );
    bot.skill_cast(skill(4, 1)).unwrap();
    failure(&mut bot, 4, SkillCode::Already, None).await;

    bot.familiar_feed(FamiliarFeed {
        seq: 5,
        at: Pos { area: 1, index: 4 },
        serial: 80,
    })
    .unwrap();
    // The GM feed's vitals opened MSG-097's window; ticks end it.
    ticks(&world, 10).await;
    let vitals = message(&mut bot, |message| match message {
        ServerMessage::CompanionVitals(vitals) if vitals.satiety == Some(10_000) => Some(vitals),
        ServerMessage::FamiliarFeedResult(reply) => panic!("feed result before vitals: {reply:?}"),
        _ => None,
    })
    .await;
    assert_eq!(vitals.id, info.id);
    let reply = feed_result(&mut bot, 5).await;
    assert_eq!(
        (reply.code, reply.gain, reply.satiety),
        (ItemCode::Ok, 10, 10_000)
    );

    // Place 1 takes only the charm; a second supply breaks the one-per-category rule.
    move_between(&mut bot, 6, (1, 5), (5, 1), 81, ItemCode::NotAllowed).await;
    move_between(&mut bot, 7, (1, 5), (5, 0), 81, ItemCode::Ok).await;
    move_between(&mut bot, 8, (1, 6), (5, 2), 82, ItemCode::NotAllowed).await;
    bot.familiar_cast(skill(9, 4)).unwrap();
    let fired = message(&mut bot, |message| match message {
        ServerMessage::SkillFire(fired) if fired.seq == Some(9) => Some(fired),
        ServerMessage::SkillFailed(failure) if failure.seq == Some(9) => panic!("{failure:?}"),
        _ => None,
    })
    .await;
    assert_eq!(fired.caster, info.id);
    // The spent mp is sent when MSG-097's window ends.
    ticks(&world, 10).await;
    let vitals = message(&mut bot, |message| match message {
        ServerMessage::CompanionVitals(vitals) if vitals.mp == 15 => Some(vitals),
        _ => None,
    })
    .await;
    assert_eq!(vitals.id, info.id);
    let supplies = places(&world, SERIAL).await;
    assert_eq!(
        supplies.first().map(|slot| (slot.item.serial, slot.item.count)),
        Some((81, 1)),
        "the places' supply paid the cast"
    );
    bot.familiar_cast(skill(10, 4)).unwrap();
    failure(&mut bot, 10, SkillCode::Cooldown, None).await;
    bot.skill_cast(skill(11, 2)).unwrap();
    let gone = wait_gone(&mut bot, CompanionGoneReason::Dismissed).await;
    assert_eq!(gone.id, info.id);
    assert_eq!(places_size(&companion_places(&mut bot).await), Some(0));

    let destroy = |seq| ItemDestroy {
        seq,
        at: Pos { area: 0, index: 1 },
        serial: SERIAL,
        count: 0,
    };
    bot.destroy_item(destroy(12)).unwrap();
    let result = item_result(&mut bot, 12).await;
    assert_eq!(
        (result.code, result.detail.map(|detail| detail.text)),
        (ItemCode::NotAllowed, Some("familiars.not_empty".to_owned()))
    );
    let summoned = summon(&mut bot, 13, 1).await;
    assert_eq!(summoned.serial, Some(SERIAL));
    bot.familiar_cast(skill(14, 4)).unwrap();
    failure(&mut bot, 14, SkillCode::Cooldown, None).await;
    set_stance(&mut bot, 15, summoned.id, Stance::Loot, CompanionCode::Ok).await;
    super::super::move_item(&bot, 16, 81, (5, 0), (1, 12), 0);
    let fallback = message(&mut bot, |message| match message {
        ServerMessage::CompanionStanceChanged(change) if change.reason == CompanionStanceReason::Supply => {
            Some(change)
        }
        ServerMessage::ItemResult(result) => panic!("item result before supply fallback: {result:?}"),
        _ => None,
    })
    .await;
    assert_eq!((fallback.id, fallback.stance), (summoned.id, Stance::Protect));
    assert_eq!(item_result(&mut bot, 16).await.code, ItemCode::Ok);
    bot.destroy_item(destroy(17)).unwrap();
    assert_eq!(item_result(&mut bot, 17).await.code, ItemCode::Ok);
    assert!(stored(&world, id).await.is_empty());
    world.end().await;
}

/// FMS-090: the places' items are stored with the record's serial; after a dismissal the next
/// summon opens the places with the same items in the same places. FMS-091 and FMS-050: an
/// equipment-category item in the places adds its `attack` to the familiar's.
#[tokio::test]
async fn fms_050_090_091_places_reopen_with_serial_bound_contents() {
    let _timed = Timed::start("fms_090_reopen");
    let world = start(&[]).await;
    const SERIAL: u64 = 700;
    let character = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![
            worn(SERIAL, 600),
            instance(1, 4, 96, 604, 3),
            instance(1, 5, 97, 605, 1),
        ]),
    )
    .await;
    record(&world, character, SERIAL, 1, "Dove", |_| ()).await;
    let (mut bot, _, _) = world.join("Keeper", character).await;
    let first = summon(&mut bot, 2, 1).await;
    move_between(&mut bot, 3, (1, 4), (5, 0), 96, ItemCode::Ok).await;
    move_between(&mut bot, 4, (1, 5), (5, 1), 97, ItemCode::Ok).await;
    let expected = places(&world, SERIAL).await;
    assert_eq!(
        expected
            .iter()
            .map(|slot| (slot.place.index, slot.item.serial, slot.item.count))
            .collect::<Vec<_>>(),
        [(0, 96, 3), (1, 97, 1)]
    );
    bot.skill_cast(skill(5, 2)).unwrap();
    let gone = wait_gone(&mut bot, CompanionGoneReason::Dismissed).await;
    assert_eq!(gone.id, first.id);
    let closed = companion_places(&mut bot).await;
    assert_eq!(places_size(&closed), Some(0));
    assert_eq!(places_items(&closed), []);
    message(&mut bot, |message| match message {
        ServerMessage::EntityDespawn(gone) if gone.id == first.id => Some(()),
        _ => None,
    })
    .await;
    assert!(
        stored(&world, character).await[0].has_contents,
        "the record knows its places hold items"
    );

    bot.skill_cast(skill(6, 1)).unwrap();
    let update = companion_places(&mut bot).await;
    assert_eq!(places_size(&update), Some(3));
    assert_eq!(places_items(&update), [(0, 96, 604, 3), (1, 97, 605, 1)]);
    let restored = info(&mut bot).await;
    assert_eq!(
        (restored.serial, restored.attack),
        (Some(SERIAL), first.attack + 3)
    );
    assert_eq!(places(&world, SERIAL).await, expected);
    world.end().await;
}
