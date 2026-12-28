//! engine#216 on the running server (TST-007, TST-040): a clan cost or counter that the
//! character's state in memory covers is taken at once, although an edit that lifted it (a GM
//! `money`, a GM `skillpoints`) reaches the saved row only at the next save. The paid write carries
//! that state, so its result and the saved row agree with the live state; nothing is saved between
//! the edit and the request (`world.save_interval` is 60 s).

use cs_bot::proto::{ClanDonate, InventoryReason, SocialAction, SocialCode, SymbolUpload};

use super::clans::{Social, clan_create, seed_clan_with, seed_gm, seed_state};
use super::*;

/// The stat `clans.points_counter` names in the counter tests: the free skill point pool, which a
/// GM `skillpoints` sets in memory only.
const POOL: u16 = 31;

fn social(text: &str) -> Content {
    Content::new().part("social", text)
}

/// Clan points on the free skill point pool (stat 31), every donation refunded on a leave.
fn pool_content() -> Content {
    social("[clans]\npoints_counter='free_skill_points'\ndonate_interval=0\n")
        .file("tables/stats.toml", "[[row]]\nid=31\nkey='free_skill_points'")
        .file(
            "profile/rules/clan_points.luau",
            "return { clan_leave_refund = function(character, clan, donated) return donated end }",
        )
}

/// The saved stat 31 of `id`.
async fn pool(f: &Social, id: CharId) -> i32 {
    f.saved(id)
        .await
        .stats
        .iter()
        .find(|stat| stat.id == POOL)
        .map_or(0, |stat| stat.value)
}

/// The money of the next `InventoryUpdate { reason: clan }`; a `SocialResult` before it fails.
async fn clan_payment(f: &Social, bot: &mut Bot) -> Option<u64> {
    f.receive(bot, |message| match message {
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Clan => {
            Some(update.money)
        }
        ServerMessage::SocialResult(result) => panic!("no payment before {result:?}"),
        _ => None,
    })
    .await
}

/// CSS-022, CSS-023 (engine#216): saved money 489 is below the cost of 500; a GM `money` raises
/// it to 90,000 in memory and the founding that follows at once takes the cost from the live
/// money: `ok` with the cost, 89,500 left live and saved. (Refused `other` before, with "stale clan
/// payment" in the log.)
#[tokio::test]
async fn css_023_a_founding_cost_covered_by_unsaved_money_is_taken() {
    let _timed = Timed::start("css_023_unsaved_money");
    let f = Social::launch(
        social("[clans]\ncreate_cost=500\n[clans.name]\nchars='ascii_alnum'\n"),
        &[("Alice", 1, 1)],
        |db, ids| {
            seed_gm(db, "Alice", GmLevel::Administrator);
            seed_state(db, ids[0], |state| state.money = 489);
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    gm(&mut a, "money 90000").await;
    assert_eq!(f.saved(f.ids[0]).await.money, 489, "the edit is not saved yet");
    clan_create(&a, "Blue");
    assert_eq!(clan_payment(&f, &mut a).await, Some(89_500));
    let result = f.result(&mut a, SocialAction::ClanCreate, SocialCode::Ok).await;
    assert_eq!(result.amount, Some(500));
    assert!(f.stored_clan("Blue").await.is_some());
    let saved = f.saved(f.ids[0]).await;
    assert_eq!((saved.money, saved.item_revision), (89_500, 1));
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-086 (engine#216): a symbol whose cost (500) only the unsaved money covers is paid and
/// stored at once.
#[tokio::test]
async fn css_086_a_symbol_cost_covered_by_unsaved_money_is_taken() {
    let _timed = Timed::start("css_086_unsaved_money");
    let f = Social::launch(
        social("[clans.symbol]\nsize=[8,8]\npixel_format='rgba8'\ncost=500\n"),
        &[("Alice", 1, 1)],
        |db, ids| {
            seed_clan_with(db, ids, "Blue", |_, _| {});
            seed_gm(db, "Alice", GmLevel::Administrator);
            seed_state(db, ids[0], |state| state.money = 100);
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    gm(&mut a, "money +1000").await;
    a.symbol_upload(SymbolUpload {
        width: 8,
        height: 8,
        pixels: [17, 47, 127, 128].repeat(64),
    })
    .unwrap();
    assert_eq!(clan_payment(&f, &mut a).await, Some(600));
    let result = f.result(&mut a, SocialAction::SymbolUpload, SocialCode::Ok).await;
    assert_eq!(result.amount, Some(500));
    assert_eq!(f.stored_clan("Blue").await.unwrap().symbol.version, 1);
    assert_eq!(f.saved(f.ids[0]).await.money, 600);
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-060 (engine#216): a donation from a counter a GM `skillpoints` set in memory (50, saved 0)
/// is taken from the live counter: `ok`, 30 left saved, 20 on the clan. (Refused `other` before,
/// "stale clan counter".)
#[tokio::test]
async fn css_060_a_donation_of_an_unsaved_counter_is_taken() {
    let _timed = Timed::start("css_060_unsaved_counter");
    let f = Social::launch(pool_content(), &[("Alice", 1, 1)], |db, ids| {
        seed_clan_with(db, ids, "Blue", |_, _| {});
        seed_gm(db, "Alice", GmLevel::Administrator);
    })
    .await;
    let (mut a, _) = f.enter(0).await;
    gm(&mut a, "skillpoints 50 Alice").await;
    assert_eq!(pool(&f, f.ids[0]).await, 0, "the edit is not saved yet");
    a.clan_donate(ClanDonate { amount: 20 }).unwrap();
    f.result(&mut a, SocialAction::ClanDonate, SocialCode::Ok).await;
    assert_eq!(pool(&f, f.ids[0]).await, 30);
    assert_eq!(f.stored_clan("Blue").await.unwrap().points, 20);
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-061 (engine#216): an online member whose counter a GM set in memory (5, saved 0) leaves and
/// gets its donation of 10 back on the live counter: `ok`, 15 saved, the clan's points 0.
/// (Refused `other` before, "stale clan counter".)
#[tokio::test]
async fn css_061_a_refund_onto_an_unsaved_counter_is_written() {
    let _timed = Timed::start("css_061_unsaved_counter");
    let f = Social::launch(pool_content(), &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids| {
        seed_clan_with(db, ids, "Blue", |clan, members| {
            clan.points = 10;
            members[1].donated = 10;
        });
        seed_gm(db, "Alice", GmLevel::Administrator);
    })
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    gm(&mut a, "skillpoints 5 Bobby").await;
    assert_eq!(pool(&f, f.ids[1]).await, 0, "the edit is not saved yet");
    b.clan_leave().unwrap();
    f.result(&mut b, SocialAction::ClanLeave, SocialCode::Ok).await;
    assert_eq!(pool(&f, f.ids[1]).await, 15);
    assert_eq!(f.stored_clan("Blue").await.unwrap().points, 0);
    f.world.harness.shutdown().await.unwrap();
}
