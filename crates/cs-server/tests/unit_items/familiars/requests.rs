//! specs/32 §9, the companions range's request rules on the specs/4C kit: one reply per request
//! with its seq and the changes before it (MSG-093), and what a dead owner may send (MSG-092).

use cs_bot::Bot;
use cs_bot::proto::*;
use cs_server::server::CombatTestCommand as Command;
use cs_storage::GmLevel;

use super::super::{NO_REGEN, Timed, instance, message, session_barrier};
use super::kit::*;

const FAMILIAR: u64 = 700;
const FOOD: u64 = 80;

fn order_of(
    seq: u16,
    companion: EntityId,
    command: CompanionCommandKind,
    stance: Option<Stance>,
) -> ClientMessage {
    ClientMessage::CompanionCommand(CompanionCommand {
        seq,
        companion,
        command,
        stance,
        target: None,
        status: None,
    })
}

fn feed_of(seq: u16, serial: u64) -> ClientMessage {
    ClientMessage::FamiliarFeed(FamiliarFeed {
        seq,
        at: Pos { area: 1, index: 4 },
        serial,
    })
}

/// Every message up to and including the first that `last` accepts.
async fn until(bot: &mut Bot, last: impl Fn(&ServerMessage) -> bool) -> Vec<ServerMessage> {
    let mut seen = Vec::new();
    message(bot, |message| {
        let done = last(&message);
        seen.push(message);
        done.then_some(())
    })
    .await;
    seen
}

/// The (seq, code) of each command result and of each feed result.
type Results = (Vec<(u16, CompanionCode)>, Vec<(u16, ItemCode)>);

/// The (seq, code) of each command result and each feed result in `seen`, in order.
fn results(seen: &[ServerMessage]) -> Results {
    let commands = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::CompanionCommandResult(result) => Some((result.seq, result.code)),
            _ => None,
        })
        .collect();
    let feeds = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::FamiliarFeedResult(result) => Some((result.seq, result.code)),
            _ => None,
        })
        .collect();
    (commands, feeds)
}

fn position(seen: &[ServerMessage], pick: impl Fn(&ServerMessage) -> bool) -> usize {
    seen.iter().position(pick).unwrap_or_else(|| panic!("{seen:#?}"))
}

/// MSG-093: every `CompanionCommand` and `FamiliarFeed` gets exactly one result carrying its seq,
/// when there is no companion, when refused and when accepted; a stance change's
/// `CompanionStanceChanged`, and a feed's `InventoryUpdate` and `CompanionVitals`, come before
/// their reply; `FamiliarSpeak` and `FamiliarLootFilter` get no reply.
#[tokio::test]
async fn msg_093_each_command_and_feed_gets_one_result_after_its_changes() {
    let _timed = Timed::start("msg_093");
    let world = start(&[("profile/rules/regen.luau", NO_REGEN)]).await;
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Player,
        holding(vec![worn(FAMILIAR, 600), instance(1, 4, FOOD, 603, 3)]),
    )
    .await;
    record(&world, id, FAMILIAR, 1, "Swift", |record| record.satiety = 5_000).await;
    let (mut bot, _, _) = world.join("Keeper", id).await;

    // No companion yet: `none`, and the feed's `familiars.none`.
    for request in [
        order_of(1, 9_999, CompanionCommandKind::Stop, None),
        feed_of(2, FOOD),
    ] {
        bot.send(request).unwrap();
    }
    let seen = until(
        &mut bot,
        |message| matches!(message, ServerMessage::FamiliarFeedResult(result) if result.seq == 2),
    )
    .await;
    assert_eq!(
        results(&seen),
        (vec![(1, CompanionCode::None)], vec![(2, ItemCode::NotAllowed)])
    );

    let pet = summon(&mut bot, 3, 1).await;
    // MSG-097's window after the summon's vitals closes.
    ticks(&world, 10).await;
    let batch = [
        order_of(4, pet.id, CompanionCommandKind::Stance, Some(Stance::Protect)),
        ClientMessage::FamiliarSpeak(FamiliarSpeak { message: 1 }),
        ClientMessage::FamiliarLootFilter(FamiliarLootFilter {
            stackable: true,
            min_value: 0,
            enabled: true,
        }),
        feed_of(5, FOOD + 1),
        order_of(6, pet.id, CompanionCommandKind::Stance, Some(Stance::Hide)),
        order_of(7, pet.id, CompanionCommandKind::Stop, None),
        feed_of(8, FOOD),
    ];
    for request in batch {
        bot.send(request).unwrap();
    }
    let mut seen = until(
        &mut bot,
        |message| matches!(message, ServerMessage::FamiliarFeedResult(result) if result.seq == 8),
    )
    .await;
    let changed = position(&seen, |message| {
        matches!(message, ServerMessage::CompanionStanceChanged(change)
            if change.id == pet.id && change.stance == Stance::Protect)
    });
    let answered = position(
        &seen,
        |message| matches!(message, ServerMessage::CompanionCommandResult(result) if result.seq == 4),
    );
    assert!(changed < answered, "{seen:#?}");
    let used = position(
        &seen,
        |message| matches!(message, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Use),
    );
    let vitals = position(&seen, |message| {
        matches!(message, ServerMessage::CompanionVitals(vitals)
            if vitals.id == pet.id && vitals.satiety == Some(5_050))
    });
    assert!(used < seen.len() - 1 && vitals < seen.len() - 1, "{seen:#?}");
    // Nothing more is answered: each request had its one result.
    session_barrier(&mut bot, |message| {
        matches!(
            message,
            ServerMessage::CompanionCommandResult(_) | ServerMessage::FamiliarFeedResult(_)
        )
    })
    .await;
    seen.retain(|message| !matches!(message, ServerMessage::CompanionSpeech(_)));
    assert_eq!(
        results(&seen),
        (
            vec![
                (4, CompanionCode::Ok),
                (6, CompanionCode::Stance),
                (7, CompanionCode::Ok)
            ],
            vec![(5, ItemCode::Stale), (8, ItemCode::Ok)]
        )
    );
    drop(bot);
    world.end().await;
}

/// MSG-092: with the familiar kept at its owner's death (`familiars.dismiss_on_owner_death`
/// false), a dead owner's `CompanionCommand` is answered `dead` except `dismiss`, which is handled
/// (`CompanionGone`, then `ok`); `FamiliarFeed` is answered `dead` and eats nothing; a familiar
/// `SkillCast` gets `SkillFailed { dead }` with its seq (SKS-031); `FamiliarSpeak` is dropped
/// (no `CompanionSpeech`); `FamiliarLootFilter` is accepted with no reply.
#[tokio::test]
async fn msg_092_a_dead_owner_may_dismiss_and_set_the_loot_filter_and_nothing_else() {
    let _timed = Timed::start("msg_092");
    let world = start(&[
        ("profile/rules/regen.luau", NO_REGEN),
        (
            "profile/world/companions.toml",
            "[familiars]\ndismiss_on_owner_death=false",
        ),
    ])
    .await;
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Player,
        holding(vec![worn(FAMILIAR, 600), instance(1, 4, FOOD, 603, 3)]),
    )
    .await;
    record(&world, id, FAMILIAR, 1, "Swift", |record| record.satiety = 5_000).await;
    let (mut bot, entity, _) = world.join("Keeper", id).await;
    let pet = summon(&mut bot, 1, 1).await;
    run(&world, Command::Kill(entity)).await;
    ticks(&world, 10).await;

    let batch = [
        order_of(2, pet.id, CompanionCommandKind::Stop, None),
        order_of(3, pet.id, CompanionCommandKind::Stance, Some(Stance::Protect)),
        feed_of(4, FOOD),
        ClientMessage::FamiliarSpeak(FamiliarSpeak { message: 1 }),
        ClientMessage::FamiliarLootFilter(FamiliarLootFilter {
            stackable: true,
            min_value: 0,
            enabled: true,
        }),
        ClientMessage::SkillCast(SkillCast {
            familiar: Some(true),
            ..skill(5, 4)
        }),
        order_of(6, pet.id, CompanionCommandKind::Dismiss, None),
    ];
    for request in batch {
        bot.send(request).unwrap();
    }
    let mut seen = until(
        &mut bot,
        |message| matches!(message, ServerMessage::CompanionCommandResult(result) if result.seq == 6),
    )
    .await;
    // Nothing more is answered, and the dead owner's session stays open.
    session_barrier(&mut bot, |message| {
        matches!(
            message,
            ServerMessage::CompanionCommandResult(_)
                | ServerMessage::FamiliarFeedResult(_)
                | ServerMessage::SkillFailed(_)
        )
    })
    .await;
    assert_eq!(
        results(&seen),
        (
            vec![
                (2, CompanionCode::Dead),
                (3, CompanionCode::Dead),
                (6, CompanionCode::Ok)
            ],
            vec![(4, ItemCode::Dead)]
        )
    );
    let failed: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::SkillFailed(failed) => Some((failed.seq, failed.code)),
            _ => None,
        })
        .collect();
    assert_eq!(failed, [(Some(5), SkillCode::Dead)]);
    let gone = position(&seen, |message| {
        matches!(message, ServerMessage::CompanionGone(gone)
            if gone.id == pet.id && gone.reason == CompanionGoneReason::Dismissed)
    });
    assert!(gone < seen.len() - 1, "{seen:#?}");
    seen.pop();
    assert!(
        !seen.iter().any(|message| matches!(
            message,
            ServerMessage::CompanionSpeech(_)
                | ServerMessage::CompanionStanceChanged(_)
                | ServerMessage::CompanionVitals(_)
        ) || matches!(message, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Use)),
        "{seen:#?}"
    );
    drop(bot);
    world.end().await;
}

/// MSG-093 with MSG-097: a feed's reply waits for its `CompanionVitals`; inside the 250 ms window
/// a second feed's reply waits for the window, and when the companion dies first, the reply is
/// sent at the next tick without them.
#[tokio::test]
async fn msg_093_097_a_held_reply_is_released_when_its_companion_dies() {
    let _timed = Timed::start("msg_093_097");
    let world = start(&[("profile/rules/regen.luau", NO_REGEN)]).await;
    let id = owner(
        &world,
        "Keeper",
        GmLevel::Player,
        holding(vec![worn(FAMILIAR, 600), instance(1, 4, FOOD, 603, 3)]),
    )
    .await;
    record(&world, id, FAMILIAR, 1, "Swift", |record| record.satiety = 5_000).await;
    let (mut bot, _, _) = world.join("Keeper", id).await;
    let pet = summon(&mut bot, 1, 1).await;
    ticks(&world, 10).await;
    let fed = |seq: u16| move |message: &ServerMessage| matches!(message, ServerMessage::FamiliarFeedResult(result) if result.seq == seq);
    bot.send(feed_of(2, FOOD)).unwrap();
    ticks(&world, 1).await;
    let seen = until(&mut bot, fed(2)).await;
    assert!(
        seen.iter()
            .any(|message| matches!(message, ServerMessage::CompanionVitals(vitals) if vitals.id == pet.id)),
        "{seen:#?}"
    );
    bot.send(feed_of(3, FOOD)).unwrap();
    session_barrier(&mut bot, fed(3)).await;
    run(&world, Command::Kill(pet.id)).await;
    ticks(&world, 1).await;
    let seen = until(&mut bot, fed(3)).await;
    assert!(
        matches!(seen.last(), Some(ServerMessage::FamiliarFeedResult(result)) if result.code == ItemCode::Ok),
        "{seen:#?}"
    );
    drop(bot);
    world.end().await;
}
