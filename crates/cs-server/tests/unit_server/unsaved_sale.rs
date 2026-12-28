//! engine#216: an NPC sale that reaches the saved row only at the next save (the item gone and
//! the money up in memory alone), for the tests of each write that stores a character's money
//! (castle payments, war and ruler payouts). Such a write carries the character's state in
//! memory, so storage as it stands right after it (what a stop without a save would load) has the
//! item gone and the money memory had, never the sale's money with the sold item back.

use cs_bot::proto::{self as p, ClientMessage as C, ServerMessage as S};
use cs_storage::{InventorySlot, ItemInstance, ItemPlace, SqliteStorage, Storage};

use super::war_life::next;
use super::*;

/// The serial of the item sold (item 2001, bag place 3).
pub(super) const SOLD: u64 = 77_001;
/// What the shop pays for it (`sell_price`).
pub(super) const SALE_PRICE: u64 = 300;

/// `content` whose shop 1 buys, whose bag (area 1, 4 places) may be sold from, and whose
/// `sell_price` quotes [`SALE_PRICE`].
pub(super) fn selling(content: Content) -> Content {
    content
        .file("tables/shops.toml", "[[row]]\nid=1\nbuys=true")
        .file(
            "tables/inventory_areas.toml",
            "[[row]]\nid=0\nkey='worn'\nkind='worn'\n[[row]]\nid=1\nkey='bag'\nkind='bag'\nsize=4\nsell=true",
        )
        .file(
            "profile/rules/sale.luau",
            &format!("return {{ sell_price = function() return {SALE_PRICE} end }}"),
        )
}

/// Puts the item to sell in bag place 3 of the saved `state`.
pub(super) fn fill_bag(state: &mut CharacterState) {
    let mut slots = state.inventory.to_vec();
    slots.push(InventorySlot {
        place: ItemPlace { area: 1, index: 3 },
        item: ItemInstance {
            serial: SOLD,
            item: 2001,
            count: 1,
            durability: 0,
            state: 0,
            expires: None,
            props: Vec::new(),
        },
    });
    state.inventory = slots.into();
}

/// As [`fill_bag`], on the saved character `id`.
pub(super) fn fill_bag_saved(db: &SqliteStorage, id: CharId) {
    let mut state = db.load_character(id).unwrap().unwrap().state;
    fill_bag(&mut state);
    db.save_character_state(id, &state).unwrap();
}

/// Whether `state` holds the item to sell.
pub(super) fn holds(state: &CharacterState) -> bool {
    state.inventory.iter().any(|slot| slot.item.serial == SOLD)
}

/// `bot` (character `id`) sells the item to the shop NPC `npc`; the sale is in memory only, so the
/// saved row still holds the item and its old money, which is returned.
pub(super) async fn sell(world: &World, bot: &mut Bot, npc: u32, id: CharId) -> u64 {
    bot.interact(npc).unwrap();
    next(bot, |m| matches!(m, S::ShopOpen(open) if open.npc == npc)).await;
    bot.send(C::ShopSell(p::ShopSell {
        seq: 216,
        npc,
        at: p::Pos { area: 1, index: 3 },
        serial: SOLD,
        count: 1,
        price: SALE_PRICE,
    }))
    .unwrap();
    let S::ItemResult(result) = next(bot, |m| matches!(m, S::ItemResult(row) if row.seq == 216)).await else {
        unreachable!()
    };
    assert_eq!(result.code, p::ItemCode::Ok, "{result:?}");
    let saved = world.saved(id).await;
    assert!(holds(&saved), "the sale is not saved yet");
    saved.money
}

/// Storage right after the paid write, as a stop without a save would load it: the item sold
/// is gone and the money is `money`, what memory had.
pub(super) async fn kept(world: &World, id: CharId, money: u64) {
    let saved = world.saved(id).await;
    assert!(!holds(&saved), "the sold item came back: {:?}", saved.inventory);
    assert_eq!(saved.money, money);
}
