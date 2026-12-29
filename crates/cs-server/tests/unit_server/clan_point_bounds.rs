//! specs/49 CSS-060, CSS-061 and CSS-086 bounds on the running server (TST-007, TST-040): the
//! donation limits at their edges, a `clan_donation` rule that takes less than the amount asked, a
//! `clan_leave_refund` result out of its range, a refunded leave that keeps the clan's alliance,
//! and a symbol cost met exactly or missed by one.

use cs_bot::proto::{ClanDonate, ClanNoticeSet, ClanRemove, SocialAction, SocialCode, SymbolUpload};
use cs_server::server::CombatTestCommand;
use cs_storage::{SqliteStorage, StatValue};

use super::clans::{Social, link_alliance, seed_clan, seed_clan_with, seed_state};
use super::*;

/// The stat `clans.points_counter` names here.
const CREDIT: u16 = 31;

/// Clan points on the stat `clan_credit`, no donation interval, `clans` extra keys and `rules`.
fn credit_content(clans: &str, rules: &str) -> Content {
    Content::new()
        .part(
            "social",
            &format!("[clans]\npoints_counter='clan_credit'\ndonate_interval=0\n{clans}\n"),
        )
        .file("tables/stats.toml", "[[row]]\nid=31\nkey='clan_credit'")
        .file("profile/rules/clan_points.luau", rules)
}

fn seed_credit(db: &SqliteStorage, id: CharId, value: i32) {
    seed_state(db, id, |state| state.stats.push(StatValue { id: CREDIT, value }));
}

/// The saved `clan_credit` of a character.
async fn credit(f: &Social, id: CharId) -> i32 {
    f.saved(id)
        .await
        .stats
        .iter()
        .find(|stat| stat.id == CREDIT)
        .map_or(0, |stat| stat.value)
}

async fn donate(f: &Social, bot: &mut Bot, amount: u64, code: SocialCode) {
    bot.clan_donate(ClanDonate { amount }).unwrap();
    f.result(bot, SocialAction::ClanDonate, code).await;
}

/// CSS-060: an amount of exactly `clans.donate_max` is taken; the counter must be at least
/// `clans.donate_min_counter` (a counter at it may give all of it, one below it gives nothing
/// although it holds the amount) and at least the amount asked, also when the `clan_donation`
/// rule takes less than that amount (here 1), so the debit alone would not refuse it.
#[tokio::test]
async fn css_060_donation_limits_hold_at_their_edges_and_against_the_amount_asked() {
    let _timed = Timed::start("css_060_donation_limits");
    let content = credit_content(
        "donate_max=100\ndonate_min_counter=25",
        "return { clan_donation = function(character, clan, amount) return { take = 1, add = amount } end }",
    );
    let f = Social::launch(
        content,
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1), ("Dave", 1, 1)],
        |db, ids| {
            seed_clan(db, ids, "Blue");
            for (&id, value) in ids.iter().zip([150, 20, 25, 30]) {
                seed_credit(db, id, value);
            }
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    let (mut c, _) = f.enter(2).await;
    let (mut d, _) = f.enter(3).await;

    donate(&f, &mut a, 100, SocialCode::Ok).await;
    assert_eq!(credit(&f, f.ids[0]).await, 149);
    // 20 holds 10 but is below the minimum of 25.
    donate(&f, &mut b, 10, SocialCode::PointsTooLow).await;
    assert_eq!(credit(&f, f.ids[1]).await, 20);
    // At the minimum, all of it.
    donate(&f, &mut c, 25, SocialCode::Ok).await;
    assert_eq!(credit(&f, f.ids[2]).await, 24);
    // 30 is past the minimum but short of the 40 asked, though the rule would take only 1.
    donate(&f, &mut d, 40, SocialCode::PointsTooLow).await;
    assert_eq!(credit(&f, f.ids[3]).await, 30);
    assert_eq!(f.stored_clan("Blue").await.unwrap().points, 125);
    drop((a, b, c, d));
    f.world.end().await;
}

/// CSS-061, CSS-150 (T-ARCH-05): `clan_leave_refund` gives a u64 at most the member's `donated`;
/// a result over it is out of range and falls back to the default 0, so the member who leaves
/// gets nothing back and the clan keeps its points.
#[tokio::test]
async fn css_061_a_refund_over_the_donated_points_falls_back_to_none() {
    let _timed = Timed::start("css_061_refund_over_donated");
    let content = credit_content(
        "",
        "return { clan_leave_refund = function(character, clan, donated) return donated + 5 end }",
    );
    let f = Social::launch(content, &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids| {
        seed_clan_with(db, ids, "Blue", |clan, members| {
            clan.points = 26;
            members[1].donated = 26;
        });
        seed_credit(db, ids[1], 34);
    })
    .await;
    let (a, _) = f.enter(0).await;
    let (mut b, b_entry) = f.enter(1).await;
    b.clan_leave().unwrap();
    f.result(&mut b, SocialAction::ClanLeave, SocialCode::Ok).await;
    zone_barrier(&mut b, b_entry.entity).await;
    assert_eq!(credit(&f, f.ids[1]).await, 34);
    assert_eq!(f.stored_clan("Blue").await.unwrap().points, 26);
    drop((a, b));
    f.world.end().await;
}

/// CSS-061 with CSS-065: a refunded leave from a clan whose tier keeps `alliance` leaves the
/// clan, and the other clan, in their alliance; only a tier without `alliance` takes it apart.
#[tokio::test]
async fn css_061_a_refunded_leave_keeps_the_clans_alliance() {
    let _timed = Timed::start("css_061_refund_keeps_alliance");
    let content = credit_content(
        "",
        "return { clan_leave_refund = function(character, clan, donated) return donated end }",
    );
    let f = Social::launch(
        content,
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |db, ids| {
            let blue = seed_clan_with(db, &ids[..2], "Blue", |clan, members| {
                clan.points = 10;
                members[1].donated = 10;
            });
            let gold = seed_clan(db, &ids[2..], "Gold");
            link_alliance(db, blue, gold);
        },
    )
    .await;
    let (a, _) = f.enter(0).await;
    let (mut b, b_entry) = f.enter(1).await;
    let blue = f.stored_clan("Blue").await.unwrap();
    assert_eq!(blue.alliance, blue.id);
    b.clan_leave().unwrap();
    f.result(&mut b, SocialAction::ClanLeave, SocialCode::Ok).await;
    zone_barrier(&mut b, b_entry.entity).await;
    assert_eq!(credit(&f, f.ids[1]).await, 10);
    let blue = f.stored_clan("Blue").await.unwrap();
    assert_eq!((blue.points, blue.alliance), (0, blue.id));
    assert_eq!(f.stored_clan("Gold").await.unwrap().alliance, blue.id);
    drop((a, b));
    f.world.end().await;
}

/// CSS-086: the upload needs money of at least `clans.symbol.cost`: a chief holding the cost
/// exactly registers and is left with none; one holding one less is refused with
/// `not_enough_money` and keeps it.
#[tokio::test]
async fn css_086_a_symbol_cost_held_exactly_is_paid_and_one_short_is_refused() {
    let _timed = Timed::start("css_086_symbol_cost_edges");
    let content = Content::new().part("social", "[clans.symbol]\nsize=[8,8]\ncost=9\ncooldown=60");
    let f = Social::launch(content, &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids| {
        seed_clan(db, &ids[..1], "Blue");
        seed_clan(db, &ids[1..], "Gold");
        for (&id, money) in ids.iter().zip([9, 8]) {
            seed_state(db, id, |state| state.money = money);
        }
    })
    .await;
    let upload = || SymbolUpload {
        width: 8,
        height: 8,
        pixels: [17, 47, 127, 128].repeat(64),
    };
    let (mut a, _) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    b.symbol_upload(upload()).unwrap();
    f.result(&mut b, SocialAction::SymbolUpload, SocialCode::NotEnoughMoney)
        .await;
    a.symbol_upload(upload()).unwrap();
    f.result(&mut a, SocialAction::SymbolUpload, SocialCode::Ok).await;
    assert_eq!(f.saved(f.ids[0]).await.money, 0);
    assert_eq!(f.stored_clan("Blue").await.unwrap().symbol.version, 1);
    assert_eq!(f.saved(f.ids[1]).await.money, 8);
    assert_eq!(f.stored_clan("Gold").await.unwrap().symbol.version, 0);
    drop((a, b));
    f.world.end().await;
}

/// CSS-086, CSS-156: two paid registrations in a row (no cooldown) are both taken: the first
/// write moves the character's revision on in memory as in storage, so the second's payment is
/// not stale.
#[tokio::test]
async fn css_086_156_two_paid_symbol_uploads_in_a_row_are_both_paid() {
    let _timed = Timed::start("css_086_two_paid_uploads");
    let content = Content::new().part("social", "[clans.symbol]\nsize=[8,8]\ncost=9\ncooldown=0");
    let f = Social::launch(content, &[("Alice", 1, 1)], |db, ids| {
        seed_clan(db, ids, "Blue");
        seed_state(db, ids[0], |state| state.money = 100);
    })
    .await;
    let (mut a, _) = f.enter(0).await;
    for pixel in [[17, 47, 127, 128], [16, 41, 123, 255]] {
        a.symbol_upload(SymbolUpload {
            width: 8,
            height: 8,
            pixels: pixel.repeat(64),
        })
        .unwrap();
        f.result(&mut a, SocialAction::SymbolUpload, SocialCode::Ok).await;
    }
    assert_eq!(f.saved(f.ids[0]).await.money, 82);
    assert_eq!(f.stored_clan("Blue").await.unwrap().symbol.version, 2);
    drop(a);
    f.world.end().await;
}

fn symbol_upload() -> SymbolUpload {
    SymbolUpload {
        width: 8,
        height: 8,
        pixels: [17, 47, 127, 128].repeat(64),
    }
}

/// Waits until `id`'s clan write is in flight (held by `HoldClanWrites`).
async fn in_flight(f: &Social, api: &cs_server::clans::api::ClanService, id: CharId) {
    timeout(WATCHDOG, async {
        while !api.retained_for_test(id).contains(&"busy characters") {
            f.world.tick(1).await.unwrap();
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the clan write of {id:?} is not in flight"));
}

/// Whether the zone holds `id`'s inventory for a pending transfer write (ISV-121).
async fn locked(f: &Social, id: CharId) -> bool {
    f.server()
        .test_item_transfers(WORLD, 1, id, None)
        .await
        .expect("the character is in zone 1")
        .0
}

/// CSS-086, CSS-156 with ISV-121: while an item transfer of the chief is pending, its money is
/// locked, so a symbol upload with a cost is answered `busy` and changes nothing; once the
/// transfer ends it registers.
#[tokio::test]
async fn css_086_156_a_paid_symbol_upload_is_busy_while_an_item_transfer_is_pending() {
    let _timed = Timed::start("css_086_busy_transfer");
    let content = Content::new().part("social", "[clans.symbol]\nsize=[8,8]\ncost=9\ncooldown=60");
    let f = Social::launch(content, &[("Alice", 1, 1)], |db, ids| {
        seed_clan(db, ids, "Blue");
        seed_state(db, ids[0], |state| state.money = 100);
    })
    .await;
    let (mut a, entered) = f.enter(0).await;
    let pending = |pending| CombatTestCommand::ItemTransferPending {
        entity: entered.entity,
        pending,
    };
    f.world.zone(pending(true)).await;
    a.symbol_upload(symbol_upload()).unwrap();
    f.result(&mut a, SocialAction::SymbolUpload, SocialCode::Busy)
        .await;
    assert_eq!(f.stored_clan("Blue").await.unwrap().symbol.version, 0);
    f.world.zone(pending(false)).await;
    a.symbol_upload(symbol_upload()).unwrap();
    f.result(&mut a, SocialAction::SymbolUpload, SocialCode::Ok).await;
    assert_eq!(f.saved(f.ids[0]).await.money, 91);
    drop(a);
    f.world.end().await;
}

/// CSS-156 with ISV-121: a clan write that takes money (a paid symbol) or changes a counter (a
/// donation) holds the character's inventory until storage answers; a write that moves neither
/// (a notice) does not.
#[tokio::test]
async fn css_156_paid_and_counter_clan_writes_hold_the_inventory_and_free_ones_do_not() {
    let _timed = Timed::start("css_156_clan_write_locks");
    let content = credit_content("[clans.symbol]\nsize=[8,8]\ncost=9\ncooldown=60", "return {}");
    let f = Social::launch(
        content,
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |db, ids| {
            // One clan each: a clan with a write in flight answers its other requests `busy`.
            seed_clan(db, &ids[..1], "Blue");
            seed_clan(db, &ids[1..2], "Green");
            seed_clan(db, &ids[2..], "Gold");
            seed_state(db, ids[0], |state| state.money = 100);
            seed_credit(db, ids[1], 10);
        },
    )
    .await;
    let ids = f.ids.clone();
    let (mut a, _) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    let (mut c, _) = f.enter(2).await;
    let api = f.clans();
    f.world.zone(CombatTestCommand::HoldClanWrites(true)).await;
    a.symbol_upload(symbol_upload()).unwrap();
    b.clan_donate(ClanDonate { amount: 4 }).unwrap();
    c.clan_notice_set(ClanNoticeSet { text: "Hold".into() }).unwrap();
    for &id in &ids {
        in_flight(&f, &api, id).await;
    }
    assert_eq!(
        (
            locked(&f, ids[0]).await,
            locked(&f, ids[1]).await,
            locked(&f, ids[2]).await
        ),
        (true, true, false)
    );
    f.world.zone(CombatTestCommand::HoldClanWrites(false)).await;
    f.result(&mut a, SocialAction::SymbolUpload, SocialCode::Ok).await;
    f.result(&mut b, SocialAction::ClanDonate, SocialCode::Ok).await;
    f.result(&mut c, SocialAction::ClanNotice, SocialCode::Ok).await;
    assert!(!locked(&f, ids[0]).await && !locked(&f, ids[1]).await);
    drop((a, b, c));
    f.world.end().await;
}

/// CSS-061 with ISV-121: a member whose item transfer is pending is not refunded while it lasts:
/// the chief's removal is answered `busy` and the member stays; after the transfer it is removed.
#[tokio::test]
async fn css_061_a_member_with_a_pending_transfer_is_not_removed_until_it_ends() {
    let _timed = Timed::start("css_061_busy_refund");
    let content = credit_content(
        "",
        "return { clan_leave_refund = function(character, clan, donated) return donated end }",
    );
    let f = Social::launch(content, &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids| {
        seed_clan_with(db, ids, "Blue", |clan, members| {
            clan.points = 10;
            members[1].donated = 10;
        });
    })
    .await;
    let (mut a, _) = f.enter(0).await;
    let (b, b_entry) = f.enter(1).await;
    let pending = |pending| CombatTestCommand::ItemTransferPending {
        entity: b_entry.entity,
        pending,
    };
    f.world.zone(pending(true)).await;
    a.clan_remove(ClanRemove {
        name: "Bobby".to_owned(),
    })
    .unwrap();
    f.result(&mut a, SocialAction::ClanRemove, SocialCode::Busy).await;
    assert!(f.clans().membership(f.ids[1]).is_some());
    f.world.zone(pending(false)).await;
    a.clan_remove(ClanRemove {
        name: "Bobby".to_owned(),
    })
    .unwrap();
    f.result(&mut a, SocialAction::ClanRemove, SocialCode::Ok).await;
    assert_eq!(credit(&f, f.ids[1]).await, 10);
    drop((a, b));
    f.world.end().await;
}
