//! ISV-019: a familiar item whose familiar places hold an item; and, in the modules below, the
//! companion requirements of specs/4C-familiars-server.md.

use cs_bot::proto::{
    ClientMessage, Interact, ItemDestroy, ItemDrop, ShopSell, TradeAnswer, TradeAsk, TradeOffer, TradePhase,
};
use cs_storage::{FamiliarRecord, FamiliarWrite, StorageOwner};

use super::*;

#[path = "familiars/cancel_kind.rs"]
mod cancel_kind;
#[path = "familiars/casts.rs"]
mod casts;
#[path = "familiars/combat.rs"]
mod combat;
#[path = "familiars/kit.rs"]
mod kit;
#[path = "familiars/lifecycle.rs"]
mod lifecycle;
#[path = "familiars/loot.rs"]
mod loot;
#[path = "familiars/places.rs"]
mod places;
#[path = "familiars/progress.rs"]
mod progress;
#[path = "familiars/records.rs"]
mod records;
#[path = "familiars/requests.rs"]
mod requests;
#[path = "familiars/seed.rs"]
mod seed;
#[path = "familiars/statuses.rs"]
mod statuses;
#[path = "familiars/storage_records.rs"]
mod storage_records;
#[path = "familiars/storage_swap.rs"]
mod storage_swap;
#[path = "familiars/targets.rs"]
mod targets;

const KINDS: &str = "
[[row]]
id=1
key='hare'
role='familiar'
template=1
item=600
level_max=40
hp=100
";

const ITEMS: &str = "
[[row]]
id=600
name='item.hare'
slots=[1]
familiar='familiar'
familiar_kind=1
[[row]]
id=604
name='item.supply'
stack_max=10
";

const AREAS: &str = "
[[row]]
id=0
key='equipment'
kind='worn'
[[row]]
id=1
key='bag'
kind='bag'
size=16
[[row]]
id=2
key='storage'
kind='storage'
size=4
[[row]]
id=5
key='places'
kind='companion'
size=3
place_accept=['number = 604']
";

fn record(serial: u64, name: &str, holder: CharId, has_contents: bool) -> FamiliarRecord {
    FamiliarRecord {
        serial,
        kind: 1,
        name: name.to_owned(),
        name_key: name.to_lowercase(),
        level: 1,
        experience: 0,
        satiety: 100,
        hp: 100,
        mp: 0,
        stance: None,
        holder: Some(holder),
        created_at: 0,
        died_at: None,
        summon_at_login: false,
        has_contents,
    }
}

/// A world with familiars and a shop NPC (template 8, shop 1) beside the start point.
async fn familiar_shop_world() -> World {
    let manifest = manifest(&["looks", "items", "companions"]);
    World::start(&[
        ("profile/profile.toml", &manifest),
        ("profile/items.toml", "[ground]\nplayer_drop = true\n"),
        (
            "profile/companions.toml",
            "[familiars]\nslot=1\nloot_supply='number = 604'\n",
        ),
        ("tables/companion_kinds.toml", KINDS),
        ("tables/items.toml", ITEMS),
        ("tables/inventory_areas.toml", AREAS),
        ("tables/shops.toml", "[[row]]\nid = 1\n"),
        (
            "tables/shop_items.toml",
            "[[row]]\nshop = 1\nitem = 604\npage = 0\nplace = 0\n",
        ),
        (
            "tables/npc_templates.toml",
            "[[row]]\nid=1\nkind='npc'\nname='npc.hare'\n[[row]]\nid=8\n",
        ),
        (
            "tables/npc_combat.toml",
            "[[row]]\nid=1\nhp_max=100\naggression='peaceful'\n[[row]]\nid=8\naggression='peaceful'\nshop=1\n",
        ),
        (
            "zones/synthetic.cszsrv",
            "format=1\nstart={position=[6.0, 0.0, 4.0], heading=0.0}\n[[spawn]]\ntemplate=8\nposition=[7.0, 0.0, 4.0]\nheading=0.0\n",
        ),
    ])
    .await
}

/// ISV-019: a familiar item whose familiar places hold an item may not be destroyed, dropped,
/// stored, sold or offered in a trade: `not_allowed` with detail `familiars.not_empty`, and
/// nothing changes. A familiar item with empty places is not held back.
///
/// The familiar's record and the contents of its places are written through the storage task
/// as the server writes them; the server reads them at zone entry.
#[tokio::test]
async fn isv_019_familiar_item_with_contents_is_not_destroyed_dropped_stored_sold_or_traded() {
    let _timed = Timed::start("familiar_items");
    let world = familiar_shop_world().await;
    const FULL: u64 = 901;
    const EMPTY: u64 = 902;
    let account = world.account("Keeper", GmLevel::Player).await;
    let id = world
        .character(
            account,
            Seed::new(
                "Keeper",
                vec![instance(1, 0, FULL, 600, 1), instance(1, 1, EMPTY, 600, 1)],
            ),
        )
        .await;
    let partner = world.player(Seed::new("Partner", vec![])).await;
    for (serial, name, places) in [
        (FULL, "Full", vec![instance(5, 0, 903, 604, 2)]),
        (EMPTY, "Empty", Vec::new()),
    ] {
        world
            .storage()
            .write_familiar(FamiliarWrite {
                record: record(serial, name, id, !places.is_empty()),
                unique_name: true,
                places: Some(places),
            })
            .unwrap()
            .await
            .unwrap();
    }
    let (mut bot, entity, entry) = world.join("Keeper", id).await;
    let (partner_bot, _, _) = world.join("Partner", partner).await;
    let shop = entry.npcs().find(|npc| npc.template == 8).unwrap().id;
    world.storage_barrier().await;
    let refused = |detail: Option<String>| assert_eq!(detail.as_deref(), Some("familiars.not_empty"));

    // Destroyed (ISV-032).
    let destroy = |seq, index, serial| ItemDestroy {
        seq,
        at: pos((1, index)),
        serial,
        count: 0,
    };
    bot.destroy_item(destroy(1, 0, FULL)).unwrap();
    refused(result_detail(&mut bot, 1, ItemCode::NotAllowed).await.1);
    // Dropped (ISV-035).
    bot.drop_item(ItemDrop {
        seq: 2,
        at: pos((1, 0)),
        serial: FULL,
        count: 0,
    })
    .unwrap();
    refused(result_detail(&mut bot, 2, ItemCode::NotAllowed).await.1);
    // Sold (ISV-063).
    bot.send(ClientMessage::Interact(Interact { target: shop }))
        .unwrap();
    message(&mut bot, |message| {
        matches!(message, ServerMessage::ShopOpen(_)).then_some(())
    })
    .await;
    bot.send(ClientMessage::ShopSell(ShopSell {
        seq: 3,
        npc: shop,
        at: pos((1, 0)),
        serial: FULL,
        count: 1,
        price: 0,
    }))
    .unwrap();
    refused(result_detail(&mut bot, 3, ItemCode::NotAllowed).await.1);
    // Stored (ISV-073).
    let owner = StorageOwner::Account(WORLD, account);
    assert_eq!(
        world
            .server()
            .install_storage_for_test(WORLD, 1, id, entity, owner, 2)
            .await,
        ItemCode::Ok
    );
    move_item(&bot, 4, FULL, (1, 0), (2, 0), 0);
    refused(result_detail(&mut bot, 4, ItemCode::NotAllowed).await.1);
    // The empty familiar item stores.
    move_item(&bot, 5, EMPTY, (1, 1), (2, 0), 0);
    result(&mut bot, 5, ItemCode::Ok).await;

    bot.send(ClientMessage::NpcWindowClose(cs_bot::proto::NpcWindowClose {
        npc: entity,
        window: cs_bot::proto::NpcWindow::Storage,
        code: None,
        detail: None,
    }))
    .unwrap();

    // Offered in a trade (ISV-075).
    partner_bot
        .send(ClientMessage::TradeAsk(TradeAsk { target: entity }))
        .unwrap();
    message(&mut bot, |message| {
        matches!(message, ServerMessage::TradeAsked(_)).then_some(())
    })
    .await;
    bot.send(ClientMessage::TradeAnswer(TradeAnswer { accept: true }))
        .unwrap();
    message(&mut bot, |message| match message {
        ServerMessage::TradeState(state) if state.state == TradePhase::Open => Some(()),
        _ => None,
    })
    .await;
    bot.offer_trade(TradeOffer {
        seq: 6,
        at: pos((1, 0)),
        serial: FULL,
        count: 1,
    })
    .unwrap();
    refused(result_detail(&mut bot, 6, ItemCode::NotAllowed).await.1);

    // Nothing left the bag but the empty one.
    let saved = world.saved(id).await;
    let bag: Vec<_> = saved
        .inventory
        .iter()
        .map(|slot| (slot.place.area, slot.place.index, slot.item.serial))
        .collect();
    assert_eq!(bag, [(1, 0, FULL)]);
    world.end().await;
}

/// ISV-063, FMS-011 and FMS-012: selling an empty familiar item removes its familiar record (written
/// with the sale, then `FamiliarRecords` naming it removed); selling a whole stack of another
/// item touches no record.
#[tokio::test]
async fn isv_063_fms_011_012_a_sold_familiar_item_takes_its_record_and_another_sale_none() {
    let _timed = Timed::start("familiar_sale");
    let world = familiar_shop_world().await;
    const SOLD: u64 = 905;
    const SUPPLY: u64 = 906;
    let id = world
        .player(Seed::new(
            "Seller",
            vec![instance(1, 0, SOLD, 600, 1), instance(1, 1, SUPPLY, 604, 3)],
        ))
        .await;
    world
        .storage()
        .write_familiar(FamiliarWrite {
            record: record(SOLD, "Sold", id, false),
            unique_name: true,
            places: Some(Vec::new()),
        })
        .unwrap()
        .await
        .unwrap();
    let (mut bot, _, entry) = world.join("Seller", id).await;
    let shop = entry.npcs().find(|npc| npc.template == 8).unwrap().id;
    world.storage_barrier().await;
    bot.send(ClientMessage::Interact(Interact { target: shop }))
        .unwrap();
    message(&mut bot, |message| {
        matches!(message, ServerMessage::ShopOpen(_)).then_some(())
    })
    .await;
    let sell = |seq, index, serial, count| {
        ClientMessage::ShopSell(ShopSell {
            seq,
            npc: shop,
            at: pos((1, index)),
            serial,
            count,
            price: 0,
        })
    };
    bot.send(sell(1, 0, SOLD, 1)).unwrap();
    let removed = message(&mut bot, |message| match message {
        ServerMessage::FamiliarRecords(records) => Some(records.removed),
        _ => None,
    })
    .await;
    assert_eq!(removed, [SOLD]);
    result(&mut bot, 1, ItemCode::Ok).await;
    let records = world.storage().load_familiars(id).unwrap().await.unwrap();
    assert!(records.is_empty(), "{records:?}");

    bot.send(sell(2, 1, SUPPLY, 3)).unwrap();
    let sold = result(&mut bot, 2, ItemCode::Ok).await;
    assert!(sold.inventory[0].changes[0].inst.is_none());
    assert!(
        !sold
            .all
            .iter()
            .any(|message| matches!(message, ServerMessage::FamiliarRecords(_))),
        "a plain sale names no record"
    );
    session_barrier(&mut bot, |message| {
        matches!(message, ServerMessage::FamiliarRecords(_))
    })
    .await;
    world.end().await;
}
