//! specs/4C §9: the loot filter, picking a bundle and taking from it. Ports of the socket tests in
//! `tests/zone/familiars/loot.rs`.

use cs_bot::Bot;
use cs_bot::proto::*;
use cs_server::server::CombatTestCommand as Command;
use cs_storage::{CharacterState, GmLevel};

use super::super::{Timed, World, instance, manifest, message};
use super::kit::*;

const DROPS: &str = "
[[row]]
table=1
index=0
kind='item'
value=608
chance=1000000
[[row]]
table=1
index=1
kind='item'
value=609
chance=1000000
[[row]]
table=1
index=2
kind='item'
value=610
chance=1000000
[[row]]
table=1
index=3
kind='item'
value=611
chance=1000000
";

/// The companion content with a monster (template 2) that drops 7 money, a stackable (608), a
/// valuable (609), a cheap (610) and a heavy (611) item; a bag of `bag_size` places; a weight
/// capacity of 10; and a familiar that looks within 7 m of itself and 8 m of its owner every 10 s,
/// consuming one supply per bundle.
async fn loot_world(bag_size: u16) -> World {
    let items = format!(
        "{ITEMS}
[[row]]
id=608
name='loot.stackable'
stack_max=10
price=10
[[row]]
id=609
name='loot.valuable'
price=1000
[[row]]
id=610
name='loot.cheap'
price=5
[[row]]
id=611
name='loot.heavy'
price=1000
weight=10000
"
    );
    let combat = COMBAT.replace(
        "id=2\nhp_max=100",
        "id=2\nhp_max=100\ndrop_table=1\nmoney_min=7\nmoney_max=7",
    );
    let areas = AREAS.replace("size=16", &format!("size={bag_size}"));
    let profile = manifest(&["looks", "companions", "companions_world", "items", "quests_party"]);
    start(&[
        ("profile/profile.toml", &profile),
        ("profile/items.toml", "[inventory]\ncapacity=10\n[ground]\nopen_range=100"),
        (
            "profile/world/companions.toml",
            "[familiars]\nloot_range=7\nowner_range=8\nloot_consumes=1\nloot_interval=10",
        ),
        ("profile/world/quests_party.toml", "[party]\nloot_modes=['round_robin']"),
        (
            "profile/rules/loot_test.luau",
            "return { hit_chance=function() return 'normal' end, damage=function() return {hp=10,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end, party_level_ok=function() return true end }",
        ),
        ("tables/items.toml", &items),
        ("tables/inventory_areas.toml", &areas),
        ("tables/npc_templates.toml", NPCS),
        ("tables/npc_combat.toml", &combat),
        ("tables/drop_tables.toml", "[[row]]\nid=1"),
        ("tables/drop_entries.toml", DROPS),
    ])
    .await
}

/// Kill a fresh monster at `at` credited to `owner`; the bundle `bot` is told of.
async fn leave_drop(world: &World, bot: &mut Bot, owner: EntityId, at: [f32; 3]) -> EntityId {
    let enemy = spawn(world, 2, at).await;
    run(
        world,
        Command::RecordNpcDamage {
            npc: enemy,
            striker: owner,
        },
    )
    .await;
    run(world, Command::Kill(enemy)).await;
    message(bot, |message| match message {
        ServerMessage::LootAvailable(bundle) if bundle.corpse == Some(enemy) => Some(bundle.bundle),
        _ => None,
    })
    .await
}

async fn contents(bot: &mut Bot, bundle: EntityId) -> LootContents {
    bot.open_loot(bundle).unwrap();
    message(bot, |message| match message {
        ServerMessage::LootContents(contents) if contents.bundle == bundle => Some(contents),
        ServerMessage::LootClosed(closed) if closed.bundle == bundle => {
            panic!("bundle inaccessible: {closed:?}")
        }
        _ => None,
    })
    .await
}

/// Every message the session sent before a round trip through it, in order.
async fn sent_so_far(bot: &mut Bot) -> Vec<ServerMessage> {
    bot.gm_command("unit-test-barrier").unwrap();
    let mut messages = Vec::new();
    message(bot, |message| {
        if matches!(&message, ServerMessage::GmResult(result) if !result.ok) {
            return Some(());
        }
        messages.push(message);
        None
    })
    .await;
    messages
}

/// The items picked up (`InventoryUpdate { reason: pick_up }`) and the last money they report.
fn picked_up(messages: &[ServerMessage]) -> (Vec<u32>, Option<u64>) {
    let mut items = Vec::new();
    let mut money = None;
    for message in messages {
        if let ServerMessage::InventoryUpdate(update) = message
            && update.reason == InventoryReason::PickUp
        {
            items.extend(
                update
                    .changes
                    .iter()
                    .filter_map(|change| change.inst.as_ref().map(|item| item.item)),
            );
            money = update.money.or(money);
        }
    }
    (items, money)
}

/// FMS-080: the latest `FamiliarLootFilter` applies. FMS-081: in `loot` stance with a supply,
/// the familiar ignores a bundle at exactly `loot_range`, walks to the nearer of two bundles at
/// an equal distance with the lower id, and skips a bundle too far from its owner with
/// `Notice { familiar, familiars.loot_too_far }`. FMS-082: within 2 m it takes the money and the
/// entries the filter wants (the stackable and the valuable, not the cheap one), leaves an entry
/// too heavy to carry, and consumes `loot_consumes` supply from its places.
#[tokio::test]
async fn fms_080_081_082_walk_tie_break_strict_range_money_filter_weight_and_owner_notice() {
    let _timed = Timed::start("fms_080_082");
    let world = loot_world(16).await;
    let hz = 20;
    const SERIAL: u64 = 700;
    let keeper = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![worn(SERIAL, 600), instance(1, 7, 850, 604, 4)]),
    )
    .await;
    record(&world, keeper, SERIAL, 1, "Finder", |_| ()).await;
    let (mut bot, entity, _) = world.join("Keeper", keeper).await;
    world
        .server()
        .place_character_for_test(keeper, 1, [12.0, 0.0, 12.0], 0.0)
        .await
        .unwrap();
    let pet = summon(&mut bot, 2, 1).await;
    let start_at = npc_position(&world, pet.id).await;
    move_between(&mut bot, 3, (1, 7), (5, 0), 850, ItemCode::Ok).await;
    // A first filter, replaced by the one that counts.
    bot.familiar_loot_filter(FamiliarLootFilter {
        enabled: false,
        stackable: false,
        min_value: 0,
    })
    .unwrap();
    bot.familiar_loot_filter(FamiliarLootFilter {
        enabled: true,
        stackable: true,
        min_value: 100,
    })
    .unwrap();
    let exact = leave_drop(
        &world,
        &mut bot,
        entity,
        [start_at[0] + 7.0, start_at[1], start_at[2]],
    )
    .await;
    set_stance(&mut bot, 4, pet.id, Stance::Loot, CompanionCode::Ok).await;
    ticks(&world, hz).await;
    assert_eq!(npc_position(&world, pet.id).await, start_at);
    assert_eq!(contents(&mut bot, exact).await.money, 7);

    let first = leave_drop(
        &world,
        &mut bot,
        entity,
        [start_at[0] + 3.0, start_at[1], start_at[2]],
    )
    .await;
    let second = leave_drop(
        &world,
        &mut bot,
        entity,
        [start_at[0] - 3.0, start_at[1], start_at[2]],
    )
    .await;
    assert!(first < second);
    ticks(&world, hz * 10).await;
    let arrived = npc_position(&world, pet.id).await;
    assert!(
        arrived[0] > start_at[0] + 1.0 && arrived[0] <= start_at[0] + 3.0,
        "{arrived:?}"
    );
    let (items, money) = picked_up(&sent_so_far(&mut bot).await);
    assert_eq!(money, Some(7));
    assert!(items.contains(&608) && items.contains(&609), "{items:?}");
    assert!(!items.contains(&610) && !items.contains(&611), "{items:?}");
    let left = contents(&mut bot, first).await;
    assert_eq!(left.money, 0);
    assert_eq!(
        left.entries.iter().map(|entry| entry.item).collect::<Vec<_>>(),
        [610, 611]
    );
    let untouched = contents(&mut bot, second).await;
    assert_eq!((untouched.money, untouched.entries.len()), (7, 4));
    let supplies = places(&world, SERIAL).await;
    assert_eq!((supplies[0].item.serial, supplies[0].item.count), (850, 3));

    ticks(&world, hz * 9 + 1).await;
    // An active trip is kept while a nearby teleport moves its owner outside the owner radius.
    world
        .server()
        .place_character_for_test(keeper, 1, [26.0, 0.0, 12.0], 0.0)
        .await
        .unwrap();
    ticks(&world, hz * 10).await;
    let notice = message(&mut bot, |message| match message {
        ServerMessage::Notice(notice) if notice.kind == "familiar" => Some(notice),
        _ => None,
    })
    .await;
    assert_eq!(notice.text.as_deref(), Some("familiars.loot_too_far"));
    assert_eq!(contents(&mut bot, exact).await.money, 7);
    world.end().await;
}

/// FMS-082: the familiar takes as its owner would: not from another player's bundle, only the
/// money when its owner's bag is full, and by the party's loot mode (round robin gives the items
/// to the partner, with `LootNotice` naming the owner as taker).
#[tokio::test]
async fn fms_082_loot_respects_private_claim_full_bag_and_party_distribution() {
    let _timed = Timed::start("fms_082");
    let world = loot_world(4).await;
    let hz = 20;
    let keeper = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        holding(vec![
            worn(700, 600),
            instance(1, 0, 851, 604, 4),
            instance(1, 1, 852, 610, 1),
            instance(1, 2, 853, 610, 1),
        ]),
    )
    .await;
    record(&world, keeper, 700, 1, "Finder", |_| ()).await;
    let peer = owner(&world, "Peer", GmLevel::Player, CharacterState::default()).await;
    let (mut bot, entity, _) = world.join("Keeper", keeper).await;
    let (mut peer_bot, peer_entity, _) = world.join("Peer", peer).await;
    let pet = summon(&mut bot, 2, 1).await;
    move_between(&mut bot, 3, (1, 0), (5, 0), 851, ItemCode::Ok).await;
    gm_as(&mut bot, "give 610 2", true).await;
    bot.familiar_loot_filter(FamiliarLootFilter {
        enabled: true,
        stackable: true,
        min_value: 100,
    })
    .unwrap();
    let denied = leave_drop(&world, &mut peer_bot, peer_entity, [9.0, 0.0, 4.0]).await;
    let full = leave_drop(&world, &mut bot, entity, [5.0, 0.0, 4.0]).await;
    set_stance(&mut bot, 4, pet.id, Stance::Loot, CompanionCode::Ok).await;
    ticks(&world, hz * 2).await;
    assert_eq!(contents(&mut peer_bot, denied).await.money, 7);
    let remainder = contents(&mut bot, full).await;
    assert_eq!((remainder.money, remainder.entries.len()), (0, 4));

    bot.party_invite(PartyInvite { name: "Peer".into() }).unwrap();
    let invite = message(&mut peer_bot, |message| match message {
        ServerMessage::PartyInvited(invite) => Some(invite),
        _ => None,
    })
    .await;
    peer_bot
        .party_answer(PartyAnswer {
            from: invite.from,
            accept: true,
            blocked: false,
        })
        .unwrap();
    message(&mut bot, |message| match message {
        ServerMessage::PartyInfo(info) => Some(info),
        _ => None,
    })
    .await;
    bot.party_loot(PartyLoot {
        mode: PartyLootMode::RoundRobin,
    })
    .unwrap();
    message(&mut bot, |message| match message {
        ServerMessage::PartyInfo(info) if info.loot == PartyLootMode::RoundRobin => Some(info),
        ServerMessage::PartyResult(result) if result.code != PartyCode::Ok => {
            panic!("could not set party loot mode: {result:?}")
        }
        _ => None,
    })
    .await;
    let shared = leave_drop(&world, &mut bot, entity, [6.0, 0.0, 4.0]).await;
    ticks(&world, hz * 10).await;
    let sent = sent_so_far(&mut peer_bot).await;
    let notice = sent
        .iter()
        .find_map(|message| match message {
            ServerMessage::LootNotice(notice) if notice.item == 608 || notice.item == 609 => Some(notice),
            _ => None,
        })
        .expect("no loot notice for the partner");
    assert_eq!(
        (notice.taker.as_str(), notice.receiver.as_str()),
        ("Keeper", "Peer")
    );
    let (items, _) = picked_up(&sent);
    let mut received: Vec<u32> = items
        .into_iter()
        .filter(|item| *item == 608 || *item == 609)
        .collect();
    received.sort_unstable();
    received.dedup();
    assert_eq!(received, [608, 609], "the partner received both wanted entries");
    let remainder = contents(&mut bot, shared).await;
    assert_eq!((remainder.money, remainder.entries.len()), (0, 2));
    world.end().await;
}
