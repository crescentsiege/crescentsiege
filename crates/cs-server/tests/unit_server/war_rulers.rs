//! Rulers, impeachment and the treasury on the running server (specs/4A WAR-090, WAR-092,
//! WAR-094): ports of `tests/zone/war_rulers.rs`. Storage is seeded through the storage's own
//! writers; the war clock is a stepped test clock and the war tick runs when a test calls it.

use std::collections::BTreeMap;
use std::sync::Arc;

use cs_bot::proto::{
    self as p, ClientMessage as C, ImpeachRequestOp as Impeach, ServerMessage as S, TreasuryOp as Treasury,
    WkcCode as Code,
};
use cs_storage::{InventorySlot, ItemInstance, ItemPlace, Storage};

use super::clans::{Player, Social, seed_clan_with};
use super::war_life::next;
use super::*;

const NOW: i64 = 1_767_225_600;
const HOUR: i64 = 3600;
const PURSE: u64 = 100_000;

const PROFILE: &str = r#"
[ruler]
title = 9
nominate_hours = 1
election_hours = 1
senators = 3
nominees = 2
vote_min_level = 3
impeach_cost = 5
senate_hours = 1
public_hours = 1
reelect_after_hours = 1
item = 2002
[[war]]
id = 7
name = "war.test"
nations = [1, 2]
zones = [2]
closing = [{ at = 0, action = "end" }]
"#;

const ITEMS: &str = r#"
[[row]]
id=1001
name="item.test_blade"
category="weapon"
slots=[0]
[[row]]
id=2001
name="item.test_supply"
category="other"
stack_max=1000
[[row]]
id=2002
name="item.test_ruler"
category="armour"
slots=[2]
durability_max=200
"#;

/// The election NPC (template 7, feature `election`), the treasury NPC (8, `treasury`) and a shop
/// (10) next to the start of zone 1, which is nation 1's home and taxed by nation 1.
fn content() -> Content {
    let zones = String::from_utf8(
        cs_testdata::build_files()
            .unwrap()
            .remove("tables/zones.toml")
            .unwrap(),
    )
    .unwrap()
    .replacen("id = 1\n", "id = 1\nhome_nation = 1\ntax_nation = 1\n", 1);
    Content::new()
        .part("war", PROFILE)
        .part("items", "[inventory]\nmoney_max=100000\n[npc]\nwindow_range=5")
        .file("tables/zones.toml", &zones)
        .file(
            "tables/nations.toml",
            "[[row]]\nid=1\nname='nation.one'\n[[row]]\nid=2\nname='nation.two'",
        )
        .file("tables/items.toml", ITEMS)
        .file(
            "tables/inventory_areas.toml",
            "[[row]]\nid=0\nkey='worn'\nkind='worn'\n[[row]]\nid=1\nkey='bag'\nkind='bag'\nsize=4",
        )
        .templates("[[row]]\nid=7\nkind='npc'\n[[row]]\nid=8\nkind='npc'\n[[row]]\nid=10\nkind='npc'\n")
        .combat(
            "[[row]]\nid=7\nhp_max=20\nfeature='election'\ntalk='auto'\n\
             [[row]]\nid=8\nhp_max=20\nfeature='treasury'\ntalk='auto'\n\
             [[row]]\nid=10\nhp_max=20\nshop=1\ntalk='auto'\n",
        )
        .file("tables/shops.toml", "[[row]]\nid=1\n")
        .file(
            "tables/shop_items.toml",
            "[[row]]\nshop=1\nitem=2001\npage=0\nplace=0\nprice=100",
        )
        .zone(
            "[[spawn]]\ntemplate=7\nposition=[4,0,5]\n\
             [[spawn]]\ntemplate=8\nposition=[4,0,6]\n\
             [[spawn]]\ntemplate=10\nposition=[5,0,4]\n",
        )
}

/// The players in order, each at (4, 0, 4) of zone 1 with level 3 and 100 money; `prepare`
/// changes their stored state. The last player is the administrator. The war clock is a test
/// clock at [`NOW`], with the monthly election on day 8 at 00:00.
async fn launch(
    players: &[Player],
    prepare: impl Fn(usize, &mut CharacterState) + Send + 'static,
) -> (Social, Arc<cs_storage::ManualClock>) {
    let mut clock = None;
    let social = Social::launch_with(
        content(),
        players,
        move |db, ids| {
            for (index, &id) in ids.iter().enumerate() {
                let mut state = db.load_character(id).unwrap().unwrap().state;
                prepare(index, &mut state);
                db.save_character_state(id, &state).unwrap();
            }
            let admin = db.load_character(*ids.last().unwrap()).unwrap().unwrap();
            db.set_gm_level(admin.account_id.unwrap(), GmLevel::Administrator)
                .unwrap();
            // Three ranked clans of nation 1: their chiefs are the senators.
            for (index, name) in ["Red", "Green", "Blue"].into_iter().enumerate() {
                seed_clan_with(db, &[ids[index]], name, |clan, _| {
                    clan.ranking = u16::try_from(index + 1).unwrap();
                });
            }
        },
        |config| {
            clock = Some(config.war.set_clock_for_test(NOW));
            config.war.election =
                Some(cs_server::config::ElectionSchedule::new("month", 8, "00:00").unwrap());
            config.limits.rate_war_burst = 200;
            config.limits.rate_items_burst = 200;
        },
    )
    .await;
    (social, clock.unwrap())
}

/// Enter as player `index`; the NPC of each template next to the start.
async fn enter(social: &Social, index: usize) -> (Bot, EntityId, BTreeMap<u32, u32>) {
    let (bot, entered, entry) = social.enter_with_entry(index).await;
    let npcs = entry.npcs().map(|npc| (npc.template, npc.id)).collect();
    (bot, entered.entity, npcs)
}

async fn send(bot: &mut Bot, request: C, accept: impl Fn(&S) -> bool) -> S {
    bot.send(request).unwrap();
    next(bot, accept).await
}

async fn impeach(
    bot: &mut Bot,
    npc: Option<u32>,
    op: Impeach,
    vote: Option<bool>,
    code: Code,
) -> p::ImpeachReply {
    let S::ImpeachReply(reply) = send(
        bot,
        C::ImpeachRequest(p::ImpeachRequest {
            npc,
            op,
            in_favour: vote,
        }),
        |m| matches!(m, S::ImpeachReply(row) if row.op != p::ImpeachReplyOp::Prompt),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(reply.code, code, "{reply:?}");
    reply
}

async fn treasury(
    bot: &mut Bot,
    npc: u32,
    op: Treasury,
    rate: Option<u8>,
    text: Option<&str>,
    code: Code,
) -> p::TreasuryReply {
    let S::TreasuryReply(reply) = send(
        bot,
        C::TreasuryRequest(p::TreasuryRequest {
            npc,
            op,
            rate,
            text: text.map(str::to_owned),
        }),
        |m| matches!(m, S::TreasuryReply(row) if row.op == op),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(reply.code, code, "{reply:?}");
    reply
}

async fn open(bot: &mut Bot, npc: u32, window: p::RulerWindow) -> p::RulerOpen {
    bot.interact(npc).unwrap();
    let S::RulerOpen(open) = next(bot, |m| matches!(m, S::RulerOpen(row) if row.window == window)).await
    else {
        unreachable!()
    };
    assert_eq!(open.npc, npc);
    open
}

/// The rulers (nation, name, introduction) a fresh login reads in `ServerList`.
async fn server_list_rulers(social: &Social, account: &str) -> Vec<(u8, String, String)> {
    let mut login = social.connect().unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    login.login(account, PASSWORD).await.unwrap().unwrap();
    let list = login.server_list().await.unwrap();
    list.rulers
        .unwrap_or_default()
        .into_iter()
        .map(|row| (row.nation, row.name, row.introduction))
        .collect()
}

/// WAR-090, WAR-094: a nation has one ruler (set again, the previous one is no longer ruler); the
/// treasury window shows the fund to the ruler only; only the ruler sets the rate (0 –
/// `tax_max`, `invalid` above; `ZoneRules` to the taxed zone's players), writes the
/// introduction that `ServerList` carries with the ruler's name, and takes one `ruler.item` a
/// term (`already`; `no_space` with a full bag). A purchase in the taxed zone pays the rate, and
/// its tax goes 10 % to the fund and the rest to the treasury; `collect` moves the fund to carried
/// money (`money_limit` past the maximum).
#[tokio::test]
async fn war_090_094_one_ruler_rate_tax_split_introduction_and_collect() {
    let _timed = Timed::start("war_090_094");
    let players: [Player; 8] = [
        ("Alice", 1, 1),
        ("Bobby", 1, 1),
        ("Cedar", 1, 1),
        ("Flora", 1, 1),
        ("Reader", 1, 1),
        ("Viewer", 1, 1),
        ("Watcher", 1, 1),
        ("Admin", 1, 1),
    ];
    let (social, _clock) = launch(&players, |index, state| {
        state.money = match index {
            0 => PURSE,
            3 => 20_000,
            _ => 100,
        };
        if index == 2 {
            state.inventory = (0..4)
                .map(|slot| InventorySlot {
                    place: ItemPlace { area: 1, index: slot },
                    item: ItemInstance {
                        serial: 100 + u64::from(slot),
                        item: 1001,
                        count: 1,
                        durability: 0,
                        state: 0,
                        expires: None,
                        props: Vec::new(),
                    },
                })
                .collect::<Vec<_>>()
                .into();
        }
    })
    .await;
    let (mut gm, _, _) = enter(&social, 7).await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let (mut bobby, _, _) = enter(&social, 1).await;
    let (mut cedar, _, _) = enter(&social, 2).await;
    let (mut flora, _, _) = enter(&social, 3).await;
    let (funds, shop) = (npcs[&8], npcs[&10]);

    assert!(server_list_rulers(&social, "Reader").await.is_empty());
    assert!(gm_reply(&mut gm, "ruler set 1 Alice").await.ok);
    let state = open(&mut alice, funds, p::RulerWindow::Treasury).await;
    assert_eq!(
        (state.is_ruler, state.ruler.as_deref(), state.fund),
        (true, Some("Alice"), Some(0))
    );
    let other = open(&mut bobby, funds, p::RulerWindow::Treasury).await;
    assert_eq!((other.is_ruler, other.fund), (false, None));

    treasury(&mut bobby, funds, Treasury::Rate, None, None, Code::NotRuler).await;
    treasury(
        &mut alice,
        funds,
        Treasury::SetRate,
        Some(11),
        None,
        Code::Invalid,
    )
    .await;
    treasury(&mut alice, funds, Treasury::SetRate, Some(10), None, Code::Ok).await;
    next(
        &mut flora,
        |m| matches!(m, S::ZoneRules(row) if row.tax_percent == 10),
    )
    .await;
    treasury(
        &mut alice,
        funds,
        Treasury::WriteIntroduction,
        None,
        Some("Welcome"),
        Code::Ok,
    )
    .await;
    let introduction = treasury(&mut alice, funds, Treasury::Introduction, None, None, Code::Ok).await;
    assert_eq!(introduction.text.as_deref(), Some("Welcome"));
    treasury(&mut alice, funds, Treasury::RulerItem, None, None, Code::Ok).await;
    treasury(&mut alice, funds, Treasury::RulerItem, None, None, Code::Already).await;
    assert!(
        social
            .saved(social.ids[0])
            .await
            .inventory
            .iter()
            .any(|slot| slot.item.item == 2002)
    );
    assert_eq!(
        server_list_rulers(&social, "Viewer").await,
        [(1, "Alice".to_owned(), "Welcome".to_owned())]
    );

    // Ten purchases at 100 + 10 % tax: 90 to the treasury, 10 to the fund.
    flora.interact(shop).unwrap();
    let S::ShopOpen(quote) = next(&mut flora, |m| matches!(m, S::ShopOpen(_))).await else {
        unreachable!()
    };
    assert_eq!((quote.tax_percent, quote.entries[0].price), (10, 110));
    for seq in 1..=10 {
        let reply = send(
            &mut flora,
            C::ShopBuy(p::ShopBuy {
                seq,
                npc: shop,
                shop: 1,
                item: 2001,
                count: 1,
                to: None,
                price: 110,
                page: 0,
                place: 0,
            }),
            |m| matches!(m, S::ItemResult(row) if row.seq == seq),
        )
        .await;
        assert!(
            matches!(&reply, S::ItemResult(row) if row.code == p::ItemCode::Ok),
            "{reply:?}"
        );
    }
    assert_eq!(social.saved(social.ids[3]).await.money, 20_000 - 1_100);
    let check = treasury(&mut bobby, funds, Treasury::Check, None, None, Code::Ok).await;
    assert_eq!(check.amount, Some(90));
    assert_eq!(
        open(&mut alice, funds, p::RulerWindow::Treasury).await.fund,
        Some(10)
    );
    treasury(&mut alice, funds, Treasury::Collect, None, None, Code::MoneyLimit).await;

    // A new ruler replaces the old one, collects the fund, and has no room for the item.
    assert!(gm_reply(&mut gm, "ruler set 1 Cedar").await.ok);
    assert!(!open(&mut alice, funds, p::RulerWindow::Treasury).await.is_ruler);
    treasury(&mut alice, funds, Treasury::Collect, None, None, Code::NotRuler).await;
    assert!(open(&mut cedar, funds, p::RulerWindow::Treasury).await.is_ruler);
    let collected = treasury(&mut cedar, funds, Treasury::Collect, None, None, Code::Ok).await;
    assert_eq!(collected.amount, Some(10));
    assert_eq!(social.saved(social.ids[2]).await.money, 110);
    treasury(&mut cedar, funds, Treasury::RulerItem, None, None, Code::NoSpace).await;
    let rulers = server_list_rulers(&social, "Watcher").await;
    assert_eq!(
        rulers
            .iter()
            .map(|(nation, name, _)| (*nation, name.as_str()))
            .collect::<Vec<_>>(),
        [(1, "Cedar")]
    );
    drop((gm, alice, bobby, cedar, flora));
    social.world.end().await;
}

/// WAR-092: `propose` needs a ruler (`no_ruler`), a senator (`not_senator`), no running
/// impeachment (`in_progress`) and the cost (`not_enough_money`); online senators get the
/// prompt; each senator votes once (`already`). Too few votes when `senate_hours` end fails it
/// (`not_in_progress` after); half the senators rounded up in favour opens the public vote
/// (level ≥ `vote_min_level`, `level`; once each), whose majority removes the ruler and schedules
/// the impeachment election `reelect_after_hours` later; `supporters` lists the senators in
/// favour. Within `impeach_blackout_days` of the next election a proposal is `too_soon`.
#[tokio::test]
async fn war_092_impeachment_senate_public_vote_removal_and_blackout() {
    let _timed = Timed::start("war_092");
    let players: [Player; 7] = [
        ("Alice", 1, 1),
        ("Bobby", 1, 1),
        ("Cedar", 1, 1),
        ("Daisy", 1, 1),
        ("Elias", 1, 1),
        ("Liam", 1, 1),
        ("Admin", 1, 1),
    ];
    let (social, clock) = launch(&players, |index, state| {
        state.money = match index {
            0 => PURSE,
            1 => 0,
            _ => 100,
        };
        state.level = if index == 5 { 2 } else { 3 };
    })
    .await;
    let (mut gm, _, _) = enter(&social, 6).await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let (mut bobby, _, _) = enter(&social, 1).await;
    let (mut cedar, _, _) = enter(&social, 2).await;
    let (mut daisy, _, _) = enter(&social, 3).await;
    let (mut elias, _, _) = enter(&social, 4).await;
    let (mut liam, _, _) = enter(&social, 5).await;
    let (election, funds) = (npcs[&7], npcs[&8]);
    let step_to = |time: i64| {
        clock.set(time);
        social.war_tick()
    };
    for bot in [
        &mut alice, &mut bobby, &mut cedar, &mut daisy, &mut elias, &mut liam,
    ] {
        open(bot, election, p::RulerWindow::Election).await;
    }

    impeach(&mut alice, Some(election), Impeach::Propose, None, Code::NoRuler).await;
    assert!(gm_reply(&mut gm, "ruler set 1 Daisy").await.ok);
    impeach(
        &mut daisy,
        Some(election),
        Impeach::Propose,
        None,
        Code::NotSenator,
    )
    .await;
    impeach(&mut alice, Some(election), Impeach::Propose, None, Code::Ok).await;
    assert_eq!(social.saved(social.ids[0]).await.money, PURSE - 5);
    next(
        &mut cedar,
        |m| matches!(m, S::ImpeachReply(row) if row.op == p::ImpeachReplyOp::Prompt),
    )
    .await;
    impeach(
        &mut alice,
        Some(election),
        Impeach::Propose,
        None,
        Code::InProgress,
    )
    .await;
    impeach(&mut alice, None, Impeach::SenateVote, Some(true), Code::Ok).await;
    impeach(&mut alice, None, Impeach::SenateVote, Some(true), Code::Already).await;
    impeach(
        &mut daisy,
        Some(election),
        Impeach::SenateVote,
        Some(true),
        Code::NotSenator,
    )
    .await;

    // One vote of three when the senate's hour ends: it fails.
    step_to(NOW + HOUR).await.unwrap();
    impeach(
        &mut cedar,
        None,
        Impeach::SenateVote,
        Some(true),
        Code::NotInProgress,
    )
    .await;
    assert!(open(&mut daisy, funds, p::RulerWindow::Treasury).await.is_ruler);

    impeach(
        &mut bobby,
        Some(election),
        Impeach::Propose,
        None,
        Code::NotEnoughMoney,
    )
    .await;
    impeach(&mut alice, Some(election), Impeach::Propose, None, Code::Ok).await;
    impeach(&mut alice, None, Impeach::SenateVote, Some(true), Code::Ok).await;
    let result = impeach(&mut cedar, None, Impeach::SenateVote, Some(true), Code::Ok).await;
    assert_eq!(result.phase, Some(p::ImpeachPhase::Public));
    let supporters = impeach(&mut alice, Some(election), Impeach::Supporters, None, Code::Ok).await;
    assert_eq!(supporters.names, ["Alice", "Cedar"]);
    impeach(
        &mut liam,
        Some(election),
        Impeach::PublicVote,
        Some(true),
        Code::Level,
    )
    .await;
    impeach(
        &mut elias,
        Some(election),
        Impeach::PublicVote,
        Some(true),
        Code::Ok,
    )
    .await;
    impeach(
        &mut elias,
        Some(election),
        Impeach::PublicVote,
        Some(false),
        Code::Already,
    )
    .await;

    // The public hour ends with more in favour: the ruler goes, an election follows an hour later.
    step_to(NOW + 2 * HOUR).await.unwrap();
    impeach(
        &mut elias,
        Some(election),
        Impeach::Status,
        None,
        Code::NotInProgress,
    )
    .await;
    assert!(!open(&mut daisy, funds, p::RulerWindow::Treasury).await.is_ruler);
    let S::ElectionReply(schedule) = send(
        &mut cedar,
        C::ElectionRequest(p::ElectionRequest {
            npc: election,
            op: p::ElectionOp::Schedule,
            name: None,
            text: None,
        }),
        |m| matches!(m, S::ElectionReply(row) if row.op == p::ElectionOp::Schedule),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        (schedule.code, schedule.phase, schedule.starts),
        (
            Code::Ok,
            Some(p::ElectionPhase::ImpeachmentElection),
            Some((NOW + 3 * HOUR) as u64)
        )
    );

    // Three days on, the next monthly election (day 8) is four days away: too soon.
    step_to(NOW + 3 * 24 * HOUR).await.unwrap();
    assert!(gm_reply(&mut gm, "ruler set 1 Daisy").await.ok);
    open(&mut cedar, election, p::RulerWindow::Election).await;
    impeach(&mut cedar, Some(election), Impeach::Propose, None, Code::TooSoon).await;
    drop((gm, alice, bobby, cedar, daisy, elias, liam));
    social.world.end().await;
}
