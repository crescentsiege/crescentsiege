//! Rulers, the election, impeachment, ruler commands, the treasury and the map vote on the running
//! server (specs/4A WAR-090 to WAR-095): ports of `tests/zone/war_rulers.rs`. Storage is seeded
//! through the storage's own writers; the war clock is a stepped test clock and the war tick runs
//! when a test calls it.

use std::collections::BTreeMap;
use std::sync::Arc;

use cs_bot::proto::{
    self as p, ClientMessage as C, ElectionOp as Election, ImpeachRequestOp as Impeach, ServerMessage as S,
    TreasuryOp as Treasury, WkcCode as Code,
};
use cs_storage::{InventorySlot, ItemInstance, ItemPlace, Storage};

use super::clans::{Player, Social, seed_clan_with};
use super::unsaved_sale::{fill_bag, kept, sell, selling};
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
plan_max = 16
vote_min_level = 3
impeach_cost = 5
senate_hours = 1
public_hours = 1
reelect_after_hours = 1
event_minutes = 1
weather_minutes = 1
weathers = [7]
item = 2002
[[war]]
id = 7
name = "war.test"
nations = [1, 2]
zones = [2]
closing = [{ at = 0, action = "end" }]
notices = { ruler_elected = "war.elected", prize = "war.prize", royal_order = "war.order" }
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

/// The election NPC (template 7, feature `election`), the treasury NPC (8, `treasury`), the map
/// vote NPC (9, a menu with `map_vote`) and a shop (10) next to the start of zone 1, which is nation 1's home and taxed by nation 1.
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
        // The names of the creation tables below (GST-110).
        .file(
            "strings/en/nation.toml",
            "'nation.one' = 'One'\n'nation.two' = 'Two'\n",
        )
        .file(
            "tables/nations.toml",
            "[[row]]\nid=1\nname='nation.one'\n[[row]]\nid=2\nname='nation.two'",
        )
        .file("tables/items.toml", ITEMS)
        .file(
            "tables/inventory_areas.toml",
            "[[row]]\nid=0\nkey='worn'\nkind='worn'\n[[row]]\nid=1\nkey='bag'\nkind='bag'\nsize=4",
        )
        .templates(
            "[[row]]\nid=7\nkind='npc'\n[[row]]\nid=8\nkind='npc'\n[[row]]\nid=9\nkind='npc'\n\
             [[row]]\nid=10\nkind='npc'\n",
        )
        .combat(
            "[[row]]\nid=7\nhp_max=20\nfeature='election'\ntalk='auto'\n\
             [[row]]\nid=8\nhp_max=20\nfeature='treasury'\ntalk='auto'\n\
             [[row]]\nid=9\nhp_max=20\nmenu=1\ntalk='auto'\n\
             [[row]]\nid=10\nhp_max=20\nshop=1\ntalk='auto'\n",
        )
        .file(
            "tables/npc_menus.toml",
            "[[row]]\nid=1\nchoices=[{control='vote',action='map_vote'}]",
        )
        .file("tables/shops.toml", "[[row]]\nid=1\n")
        .file(
            "tables/shop_items.toml",
            "[[row]]\nshop=1\nitem=2001\npage=0\nplace=0\nprice=100",
        )
        .zone(
            "[[spawn]]\ntemplate=7\nposition=[4,0,5]\n\
             [[spawn]]\ntemplate=8\nposition=[4,0,6]\n\
             [[spawn]]\ntemplate=9\nposition=[4,0,7]\n\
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
    launch_content(content(), players, prepare, |_, _| ()).await
}

/// As [`launch`], from `content`, with `seed` writing more through the storage after the players.
async fn launch_content(
    content: Content,
    players: &[Player],
    prepare: impl Fn(usize, &mut CharacterState) + Send + 'static,
    seed: impl FnOnce(&cs_storage::SqliteStorage, &[CharId]) + Send + 'static,
) -> (Social, Arc<cs_storage::ManualClock>) {
    let mut clock = None;
    let social = Social::launch_with(
        content,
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
            seed(db, ids);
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

async fn elect(
    bot: &mut Bot,
    npc: u32,
    op: Election,
    name: Option<&str>,
    text: Option<&str>,
    code: Code,
) -> p::ElectionReply {
    let S::ElectionReply(reply) = send(
        bot,
        C::ElectionRequest(p::ElectionRequest {
            npc,
            op,
            name: name.map(str::to_owned),
            text: text.map(str::to_owned),
        }),
        |m| matches!(m, S::ElectionReply(row) if row.op == op),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(reply.code, code, "{op:?} {name:?}: {reply:?}");
    reply
}

/// WAR-091: the election window must be open (`not_allowed`); its schedule is the next
/// configured start. Before the election opens a nomination is `not_open`. Only a senator (a
/// chief of the top `senators` ranked clans) nominates (`not_allowed`), once (`already`), a
/// character of the nation (`not_found`, `other_nation`) not yet nominated (`already`), up to
/// `nominees` (`full`); a nominee may turn the nomination down (`not_nominee` after). A nominee
/// posts a plan of at most `plan_max` bytes (`too_long`), the last one kept, which anyone reads.
/// In the vote a voter of at least `vote_min_level` (`level`) votes once (`already`) for a
/// nominee (`not_nominee`); at the end the nominee with the most votes is ruler, told by notice.
#[tokio::test]
async fn war_091_nomination_plans_vote_and_the_elected_ruler() {
    let _timed = Timed::start("war_091");
    let players: [Player; 8] = [
        ("Alice", 1, 1),
        ("Bobby", 1, 1),
        ("Cedar", 1, 1),
        ("Daisy", 1, 1),
        ("Elias", 1, 1),
        ("Liam", 1, 1),
        ("Enemy", 2, 1),
        ("Admin", 1, 1),
    ];
    let (social, clock) = launch(&players, |index, state| {
        state.level = if index == 5 { 2 } else { 3 };
    })
    .await;
    let [alice, bobby, cedar, daisy, elias, liam] = [0, 1, 2, 3, 4, 5];
    let (mut gm, _, _) = enter(&social, 7).await;
    let (first, _, npcs) = enter(&social, alice).await;
    let mut bots = vec![first];
    for index in bobby..=liam {
        bots.push(enter(&social, index).await.0);
    }
    let (election, funds) = (npcs[&7], npcs[&8]);

    elect(
        &mut bots[alice],
        election,
        Election::Nominees,
        None,
        None,
        Code::NotAllowed,
    )
    .await;
    for bot in &mut bots {
        open(bot, election, p::RulerWindow::Election).await;
    }
    let schedule = elect(
        &mut bots[alice],
        election,
        Election::Schedule,
        None,
        None,
        Code::Ok,
    )
    .await;
    assert_eq!(schedule.starts, Some((NOW + 7 * 24 * HOUR) as u64));
    // `election_hours` (1) after the start it ends.
    assert_eq!(schedule.ends, Some((NOW + 7 * 24 * HOUR + HOUR) as u64));
    elect(
        &mut bots[alice],
        election,
        Election::Nominate,
        Some("Alice"),
        None,
        Code::NotOpen,
    )
    .await;
    assert!(gm_reply(&mut gm, "election start 1").await.ok);
    // A GM-started election opens its nomination now and starts `nominate_hours` (1) later.
    let started = elect(
        &mut bots[alice],
        election,
        Election::Schedule,
        None,
        None,
        Code::Ok,
    )
    .await;
    assert_eq!(
        (started.phase, started.starts),
        (Some(p::ElectionPhase::Nomination), Some((NOW + HOUR) as u64))
    );

    for (who, name, code) in [
        (daisy, "Daisy", Code::NotAllowed),
        (alice, "Nobody", Code::NotFound),
        (alice, "Enemy", Code::OtherNation),
        (alice, "Alice", Code::Ok),
        (alice, "Cedar", Code::Already),
        (bobby, "Alice", Code::Already),
        (bobby, "Daisy", Code::Ok),
        (cedar, "Cedar", Code::Full),
    ] {
        elect(
            &mut bots[who],
            election,
            Election::Nominate,
            Some(name),
            None,
            code,
        )
        .await;
    }
    elect(
        &mut bots[daisy],
        election,
        Election::TurnDown,
        None,
        None,
        Code::Ok,
    )
    .await;
    elect(
        &mut bots[daisy],
        election,
        Election::TurnDown,
        None,
        None,
        Code::NotNominee,
    )
    .await;
    elect(
        &mut bots[cedar],
        election,
        Election::Nominate,
        Some("Cedar"),
        None,
        Code::Ok,
    )
    .await;

    for (text, code) in [
        ("An oversized plan", Code::TooLong),
        ("First plan", Code::Ok),
        ("Better plan", Code::Ok),
    ] {
        elect(
            &mut bots[alice],
            election,
            Election::PostPlan,
            None,
            Some(text),
            code,
        )
        .await;
    }
    let plan = elect(
        &mut bots[bobby],
        election,
        Election::Plan,
        Some("Alice"),
        None,
        Code::Ok,
    )
    .await;
    assert_eq!(plan.text.as_deref(), Some("Better plan"));
    let plans = elect(&mut bots[elias], election, Election::Plans, None, None, Code::Ok).await;
    assert_eq!(
        plans.nominees.into_iter().map(|row| row.name).collect::<Vec<_>>(),
        ["Alice", "Cedar"]
    );

    assert!(gm_reply(&mut gm, "election end 1").await.ok);
    // Ended during the nomination, the vote starts now and lasts `election_hours` (1).
    let voting = elect(
        &mut bots[alice],
        election,
        Election::Schedule,
        None,
        None,
        Code::Ok,
    )
    .await;
    assert_eq!(
        (voting.phase, voting.starts, voting.ends),
        (
            Some(p::ElectionPhase::Election),
            Some(NOW as u64),
            Some((NOW + HOUR) as u64)
        )
    );
    elect(
        &mut bots[alice],
        election,
        Election::Vote,
        Some("Daisy"),
        None,
        Code::NotNominee,
    )
    .await;
    for (who, choice, code) in [
        (alice, "Alice", Code::Ok),
        (bobby, "Alice", Code::Ok),
        (daisy, "Alice", Code::Ok),
        (cedar, "Cedar", Code::Ok),
        (elias, "Cedar", Code::Ok),
        (liam, "Cedar", Code::Level),
        (alice, "Cedar", Code::Already),
    ] {
        elect(&mut bots[who], election, Election::Vote, Some(choice), None, code).await;
    }
    assert!(gm_reply(&mut gm, "election end 1").await.ok);
    let S::Notice(elected) = next(
        &mut bots[alice],
        |m| matches!(m, S::Notice(row) if row.text.as_deref() == Some("war.elected")),
    )
    .await
    else {
        unreachable!()
    };
    // Q-1721: `ruler_elected`'s declared order (WAR-110).
    assert_eq!(
        elected.args,
        declared_args::args(
            declared_args::war("ruler_elected"),
            &[("name", "Alice"), ("nation", "@nation.one"), ("war", "@war.test")]
        )
    );
    let state = open(&mut bots[alice], funds, p::RulerWindow::Treasury).await;
    assert_eq!((state.is_ruler, state.ruler.as_deref()), (true, Some("Alice")));
    let other = open(&mut bots[cedar], funds, p::RulerWindow::Treasury).await;
    assert!(!other.is_ruler);

    // The next scheduled election's nomination opens `nominate_hours` (1) before its start.
    let starts = NOW + 7 * 24 * HOUR;
    open(&mut bots[alice], election, p::RulerWindow::Election).await;
    for (at, phase) in [
        (starts - HOUR - 1, p::ElectionPhase::None),
        (starts - HOUR, p::ElectionPhase::Nomination),
    ] {
        clock.set(at);
        let schedule = elect(
            &mut bots[alice],
            election,
            Election::Schedule,
            None,
            None,
            Code::Ok,
        )
        .await;
        assert_eq!(
            (schedule.phase, schedule.starts),
            (Some(phase), Some(starts as u64)),
            "{at}"
        );
    }
    social.world.harness.shutdown().await.unwrap();
}

/// WAR-091: a nominee whose character is deleted during the election is no longer listed among
/// the nominees.
#[tokio::test]
async fn war_091_a_deleted_nominee_is_no_longer_listed() {
    let _timed = Timed::start("war_091_deleted");
    let players: [Player; 5] = [
        ("Alice", 1, 1),
        ("Bobby", 1, 1),
        ("Cedar", 1, 1),
        ("Daisy", 1, 1),
        ("Admin", 1, 1),
    ];
    let (social, _clock) = launch(&players, |_, _| ()).await;
    let (mut gm, _, _) = enter(&social, 4).await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let (mut bobby, _, _) = enter(&social, 1).await;
    let election = npcs[&7];
    for bot in [&mut alice, &mut bobby] {
        open(bot, election, p::RulerWindow::Election).await;
    }
    assert!(gm_reply(&mut gm, "election start 1").await.ok);
    for (bot, name) in [(&mut alice, "Alice"), (&mut bobby, "Daisy")] {
        elect(bot, election, Election::Nominate, Some(name), None, Code::Ok).await;
    }
    let listed = |reply: p::ElectionReply| reply.nominees.into_iter().map(|row| row.name).collect::<Vec<_>>();
    let nominees = elect(&mut alice, election, Election::Nominees, None, None, Code::Ok).await;
    assert_eq!(listed(nominees), ["Alice", "Daisy"]);

    social
        .storage()
        .delete_character(social.ids[3])
        .unwrap()
        .await
        .unwrap();
    let nominees = elect(&mut alice, election, Election::Nominees, None, None, Code::Ok).await;
    assert_eq!(listed(nominees), ["Alice"]);
    social.world.harness.shutdown().await.unwrap();
}

/// WAR-091: the war tick ends a scheduled election at its end without any request: the
/// nominee with the most votes is ruler, told by notice, and the ruler's `EntityStanding` is
/// sent, also when the ruler is re-elected.
#[tokio::test]
async fn war_091_the_war_tick_ends_the_election() {
    let _timed = Timed::start("war_091_tick");
    let players: [Player; 4] = [("Alice", 1, 1), ("Bobby", 1, 1), ("Cedar", 1, 1), ("Admin", 1, 1)];
    let (social, clock) = launch(&players, |_, _| ()).await;
    let (mut gm, _, _) = enter(&social, 3).await;
    let (mut alice, alice_entity, npcs) = enter(&social, 0).await;
    let election = npcs[&7];
    open(&mut alice, election, p::RulerWindow::Election).await;
    // Alice already rules: her re-election still sends her standing.
    assert!(gm_reply(&mut gm, "ruler set 1 Alice").await.ok);
    let standing = move |m: &S| matches!(m, S::EntityStanding(row) if row.id == alice_entity);
    next(&mut alice, standing).await;
    let starts = NOW + 7 * 24 * HOUR;
    clock.set(starts - HOUR);
    elect(
        &mut alice,
        election,
        Election::Nominate,
        Some("Alice"),
        None,
        Code::Ok,
    )
    .await;
    clock.set(starts);
    elect(
        &mut alice,
        election,
        Election::Vote,
        Some("Alice"),
        None,
        Code::Ok,
    )
    .await;
    clock.set(starts + HOUR);
    social.war_tick().await.unwrap();
    let elected = |m: &S| matches!(m, S::Notice(row) if row.text.as_deref() == Some("war.elected"));
    let (mut noticed, mut refreshed) = (false, false);
    while !(noticed && refreshed) {
        let message = next(&mut alice, |m| elected(m) || standing(m)).await;
        noticed |= elected(&message);
        refreshed |= standing(&message);
    }
    // The next month's election (8 February, 38 days on) opens for nomination in its turn.
    let next_starts = NOW + 38 * 24 * HOUR;
    clock.set(next_starts - HOUR);
    elect(
        &mut alice,
        election,
        Election::Nominate,
        Some("Alice"),
        None,
        Code::Ok,
    )
    .await;
    social.world.harness.shutdown().await.unwrap();
}

/// WAR-091: a vote during the nomination is `not_open`; a scheduled election a GM ends early
/// stays over: its schedule does not open it again before its own end (`not_open`).
#[tokio::test]
async fn war_091_a_scheduled_election_ended_early_stays_over() {
    let _timed = Timed::start("war_091_early");
    let players: [Player; 4] = [("Alice", 1, 1), ("Bobby", 1, 1), ("Cedar", 1, 1), ("Admin", 1, 1)];
    let (social, clock) = launch(&players, |_, _| ()).await;
    let (mut gm, _, _) = enter(&social, 3).await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let (mut bobby, _, _) = enter(&social, 1).await;
    let election = npcs[&7];
    for bot in [&mut alice, &mut bobby] {
        open(bot, election, p::RulerWindow::Election).await;
    }
    let starts = NOW + 7 * 24 * HOUR;
    clock.set(starts - HOUR);
    elect(
        &mut alice,
        election,
        Election::Nominate,
        Some("Alice"),
        None,
        Code::Ok,
    )
    .await;
    // No vote during the nomination.
    elect(
        &mut bobby,
        election,
        Election::Vote,
        Some("Alice"),
        None,
        Code::NotOpen,
    )
    .await;
    clock.set(starts + HOUR / 2);
    elect(
        &mut alice,
        election,
        Election::Vote,
        Some("Alice"),
        None,
        Code::Ok,
    )
    .await;
    assert!(gm_reply(&mut gm, "election end 1").await.ok);
    elect(
        &mut bobby,
        election,
        Election::Vote,
        Some("Alice"),
        None,
        Code::NotOpen,
    )
    .await;
    social.world.harness.shutdown().await.unwrap();
}

/// WAR-091, WAR-115: `election start` opens a nomination now with the vote `nominate_hours`
/// later; given again during the nomination it starts the vote now, and during the vote it is
/// refused (`already`).
#[tokio::test]
async fn war_091_115_a_second_election_start_moves_the_vote_to_now() {
    let _timed = Timed::start("war_091_restart");
    let players: [Player; 4] = [("Alice", 1, 1), ("Bobby", 1, 1), ("Cedar", 1, 1), ("Admin", 1, 1)];
    let (social, _clock) = launch(&players, |_, _| ()).await;
    let (mut gm, _, _) = enter(&social, 3).await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let election = npcs[&7];
    open(&mut alice, election, p::RulerWindow::Election).await;
    let mut phases = Vec::new();
    for _ in 0..2 {
        assert!(gm_reply(&mut gm, "election start 1").await.ok);
        let schedule = elect(&mut alice, election, Election::Schedule, None, None, Code::Ok).await;
        phases.push((schedule.phase, schedule.starts));
    }
    assert_eq!(
        phases,
        [
            (Some(p::ElectionPhase::Nomination), Some((NOW + HOUR) as u64)),
            (Some(p::ElectionPhase::Election), Some(NOW as u64)),
        ]
    );
    assert!(!gm_reply(&mut gm, "election start 1").await.ok);
    social.world.harness.shutdown().await.unwrap();
}

/// WAR-091: at the very end of a scheduled election that nobody held, the schedule names the next
/// one, not the one just over.
#[tokio::test]
async fn war_091_at_an_unheld_election_end_the_schedule_is_the_next_one() {
    let _timed = Timed::start("war_091_unheld");
    let players: [Player; 4] = [("Alice", 1, 1), ("Bobby", 1, 1), ("Cedar", 1, 1), ("Admin", 1, 1)];
    let (social, clock) = launch(&players, |_, _| ()).await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let election = npcs[&7];
    open(&mut alice, election, p::RulerWindow::Election).await;
    clock.set(NOW + 7 * 24 * HOUR + HOUR);
    let schedule = elect(&mut alice, election, Election::Schedule, None, None, Code::Ok).await;
    assert_eq!(
        (schedule.phase, schedule.starts),
        (Some(p::ElectionPhase::None), Some((NOW + 38 * 24 * HOUR) as u64))
    );
    social.world.harness.shutdown().await.unwrap();
}

/// WAR-092: a vote belongs to `senate_vote` and `public_vote` only, which must carry one: a
/// request at the NPC with a vote it may not have, or without the vote it needs, is `invalid`.
#[tokio::test]
async fn war_092_an_impeach_request_with_a_misplaced_or_missing_vote_is_invalid() {
    let _timed = Timed::start("war_092_invalid");
    let players: [Player; 4] = [("Alice", 1, 1), ("Bobby", 1, 1), ("Cedar", 1, 1), ("Admin", 1, 1)];
    let (social, _clock) = launch(&players, |_, _| ()).await;
    let (mut gm, _, _) = enter(&social, 3).await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let election = npcs[&7];
    open(&mut alice, election, p::RulerWindow::Election).await;
    assert!(gm_reply(&mut gm, "ruler set 1 Cedar").await.ok);
    for (npc, op, vote) in [
        (Some(election), Impeach::Status, Some(true)),
        (Some(election), Impeach::Propose, Some(false)),
        (Some(election), Impeach::PublicVote, None),
        (Some(election), Impeach::SenateVote, None),
    ] {
        impeach(&mut alice, npc, op, vote, Code::Invalid).await;
    }
    impeach(&mut alice, Some(election), Impeach::Propose, None, Code::Ok).await;
    social.world.harness.shutdown().await.unwrap();
}

/// WAR-092: a proposal prompts the online senators only: a player who is not a senator gets no
/// prompt before the reply to its next request.
#[tokio::test]
async fn war_092_only_senators_are_prompted() {
    let _timed = Timed::start("war_092_prompted");
    let players: [Player; 5] = [
        ("Alice", 1, 1),
        ("Bobby", 1, 1),
        ("Cedar", 1, 1),
        ("Daisy", 1, 1),
        ("Admin", 1, 1),
    ];
    let (social, _clock) = launch(&players, |_, _| ()).await;
    let (mut gm, _, _) = enter(&social, 4).await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let (mut bobby, _, _) = enter(&social, 1).await;
    let (mut daisy, _, _) = enter(&social, 3).await;
    let election = npcs[&7];
    for bot in [&mut alice, &mut daisy] {
        open(bot, election, p::RulerWindow::Election).await;
    }
    assert!(gm_reply(&mut gm, "ruler set 1 Cedar").await.ok);
    impeach(&mut alice, Some(election), Impeach::Propose, None, Code::Ok).await;
    next(
        &mut bobby,
        |m| matches!(m, S::ImpeachReply(row) if row.op == p::ImpeachReplyOp::Prompt),
    )
    .await;
    let S::ImpeachReply(reply) = send(
        &mut daisy,
        C::ImpeachRequest(p::ImpeachRequest {
            npc: Some(election),
            op: Impeach::Status,
            in_favour: None,
        }),
        |m| matches!(m, S::ImpeachReply(_)),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!((reply.op, reply.code), (p::ImpeachReplyOp::Status, Code::Ok));
    social.world.harness.shutdown().await.unwrap();
}

/// WAR-092: the public vote removes the ruler only with more in favour than against: a tie when
/// the public hour ends keeps the ruler and closes the impeachment.
#[tokio::test]
async fn war_092_a_tied_public_vote_keeps_the_ruler() {
    let _timed = Timed::start("war_092_tied");
    let players: [Player; 5] = [
        ("Alice", 1, 1),
        ("Bobby", 1, 1),
        ("Cedar", 1, 1),
        ("Daisy", 1, 1),
        ("Admin", 1, 1),
    ];
    let (social, clock) = launch(&players, |_, _| ()).await;
    let (mut gm, _, _) = enter(&social, 4).await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let (mut bobby, _, _) = enter(&social, 1).await;
    let (mut daisy, _, _) = enter(&social, 3).await;
    let (election, funds) = (npcs[&7], npcs[&8]);
    for bot in [&mut alice, &mut bobby, &mut daisy] {
        open(bot, election, p::RulerWindow::Election).await;
    }
    assert!(gm_reply(&mut gm, "ruler set 1 Daisy").await.ok);
    impeach(&mut alice, Some(election), Impeach::Propose, None, Code::Ok).await;
    impeach(&mut alice, None, Impeach::SenateVote, Some(true), Code::Ok).await;
    let opened = impeach(&mut bobby, None, Impeach::SenateVote, Some(true), Code::Ok).await;
    assert_eq!(opened.phase, Some(p::ImpeachPhase::Public));
    for (bot, vote) in [(&mut alice, true), (&mut bobby, false)] {
        impeach(bot, Some(election), Impeach::PublicVote, Some(vote), Code::Ok).await;
    }
    clock.set(NOW + HOUR);
    social.war_tick().await.unwrap();
    impeach(
        &mut alice,
        Some(election),
        Impeach::Status,
        None,
        Code::NotInProgress,
    )
    .await;
    assert!(open(&mut daisy, funds, p::RulerWindow::Treasury).await.is_ruler);
    social.world.harness.shutdown().await.unwrap();
}

/// WAR-091: a scheduled election nobody looked at before its vote opened is found by the first
/// request during the vote: it is open, with its own start, and its nomination is over
/// (`not_open` to nominate, turn down or post a plan).
#[tokio::test]
async fn war_091_an_election_first_seen_during_its_vote_is_open() {
    let _timed = Timed::start("war_091_first_seen");
    let players: [Player; 4] = [("Alice", 1, 1), ("Bobby", 1, 1), ("Cedar", 1, 1), ("Admin", 1, 1)];
    let (social, clock) = launch(&players, |_, _| ()).await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let election = npcs[&7];
    open(&mut alice, election, p::RulerWindow::Election).await;
    let starts = NOW + 7 * 24 * HOUR;
    clock.set(starts + HOUR / 2);
    let schedule = elect(&mut alice, election, Election::Schedule, None, None, Code::Ok).await;
    assert_eq!(
        (schedule.phase, schedule.starts),
        (Some(p::ElectionPhase::Election), Some(starts as u64))
    );
    for (op, name, text) in [
        (Election::Nominate, Some("Alice"), None),
        (Election::TurnDown, None, None),
        (Election::PostPlan, None, Some("Plan")),
    ] {
        elect(&mut alice, election, op, name, text, Code::NotOpen).await;
    }
    social.world.harness.shutdown().await.unwrap();
}

/// WAR-092, WAR-073: when the public vote removes the ruler, the removed ruler's standing is sent
/// again, now without the ruler's title.
#[tokio::test]
async fn war_073_092_an_impeached_ruler_loses_the_title_at_once() {
    let _timed = Timed::start("war_092_removed");
    let players: [Player; 5] = [
        ("Alice", 1, 1),
        ("Bobby", 1, 1),
        ("Cedar", 1, 1),
        ("Daisy", 1, 1),
        ("Admin", 1, 1),
    ];
    let (social, clock) = launch(&players, |_, _| ()).await;
    let (mut gm, _, _) = enter(&social, 4).await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let (mut bobby, _, _) = enter(&social, 1).await;
    let (mut daisy, daisy_entity, _) = enter(&social, 3).await;
    let election = npcs[&7];
    for bot in [&mut alice, &mut bobby] {
        open(bot, election, p::RulerWindow::Election).await;
    }
    let titled = move |title: u16| move |m: &S| matches!(m, S::EntityStanding(row) if row.id == daisy_entity && row.standing.title == title);
    assert!(gm_reply(&mut gm, "ruler set 1 Daisy").await.ok);
    next(&mut daisy, titled(9)).await;
    impeach(&mut alice, Some(election), Impeach::Propose, None, Code::Ok).await;
    for bot in [&mut alice, &mut bobby] {
        impeach(bot, None, Impeach::SenateVote, Some(true), Code::Ok).await;
    }
    for bot in [&mut alice, &mut bobby] {
        impeach(bot, Some(election), Impeach::PublicVote, Some(true), Code::Ok).await;
    }
    clock.set(NOW + HOUR);
    social.war_tick().await.unwrap();
    next(&mut daisy, titled(0)).await;
    social.world.harness.shutdown().await.unwrap();
}

/// WAR-092: the blackout before the next election ignores an election already over: right after
/// an election ends, with the next one seven days away, a proposal is accepted.
#[tokio::test]
async fn war_092_a_finished_election_does_not_start_the_blackout() {
    let _timed = Timed::start("war_092_finished");
    let players: [Player; 4] = [("Alice", 1, 1), ("Bobby", 1, 1), ("Cedar", 1, 1), ("Admin", 1, 1)];
    let (social, _clock) = launch(&players, |_, _| ()).await;
    let (mut gm, _, _) = enter(&social, 3).await;
    let (mut bobby, _, npcs) = enter(&social, 1).await;
    let election = npcs[&7];
    open(&mut bobby, election, p::RulerWindow::Election).await;
    assert!(gm_reply(&mut gm, "ruler set 1 Cedar").await.ok);
    for line in ["election start 1", "election end 1", "election end 1"] {
        assert!(gm_reply(&mut gm, line).await.ok, "{line}");
    }
    impeach(&mut bobby, Some(election), Impeach::Propose, None, Code::Ok).await;
    social.world.harness.shutdown().await.unwrap();
}

/// WAR-092: with a scripted `senator` rule the senate is every character of the nation the rule
/// names, not the ranked chiefs: here two of three chiefs, so one vote is half the senate and
/// opens the public vote; a character of another nation the rule names is not a senator (with
/// it the senate would be three and one vote too few).
#[tokio::test]
async fn war_092_a_scripted_senate_is_the_nation_characters_the_rule_names() {
    let _timed = Timed::start("war_092_scripted");
    let players: [Player; 5] = [
        ("Alice", 1, 1),
        ("Bobby", 1, 1),
        ("Cedar", 1, 1),
        ("Enemy", 2, 1),
        ("Admin", 1, 1),
    ];
    let content = content().rules(
        "return { senator = function(character) return character.name == \"Alice\" or character.name == \"Bobby\" or character.name == \"Enemy\" end }",
    );
    let (social, _clock) = launch_content(content, &players, |_, _| (), |_, _| ()).await;
    let (mut gm, _, _) = enter(&social, 4).await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let election = npcs[&7];
    open(&mut alice, election, p::RulerWindow::Election).await;
    assert!(gm_reply(&mut gm, "ruler set 1 Cedar").await.ok);
    impeach(&mut alice, Some(election), Impeach::Propose, None, Code::Ok).await;
    let voted = impeach(&mut alice, None, Impeach::SenateVote, Some(true), Code::Ok).await;
    assert_eq!(voted.phase, Some(p::ImpeachPhase::Public));
    social.world.harness.shutdown().await.unwrap();
}

fn order(command: p::RulerCommandKind) -> p::RulerCommand {
    p::RulerCommand {
        command,
        rate: None,
        amount: None,
        weather: None,
        name: None,
        text: None,
    }
}

async fn king(bot: &mut Bot, request: p::RulerCommand, code: Code) {
    let command = request.command;
    let S::RulerCommandResult(reply) = send(
        bot,
        C::RulerCommand(request),
        |m| matches!(m, S::RulerCommandResult(reply) if reply.command == command),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(reply.code, code, "{command:?}: {reply:?}");
}

/// WAR-093: royal weather lasts `weather_minutes`: the war tick keeps it until then (another
/// weather is `already`) and ends it at its end (another is accepted).
#[tokio::test]
async fn war_093_royal_weather_lasts_until_its_end() {
    use p::RulerCommandKind as King;
    let _timed = Timed::start("war_093_weather");
    let players: [Player; 4] = [("Alice", 1, 1), ("Bobby", 1, 1), ("Cedar", 1, 1), ("Admin", 1, 1)];
    let (social, clock) = launch_content(
        content(),
        &players,
        |_, _| (),
        |db, ids| {
            use cs_storage::rulers::{Change, Nation, NationRows, Request};
            use cs_storage::world::WorldRequest;
            let nation = Nation {
                ruler: Some(ids[0]),
                treasury: 900,
                term_started: NOW,
                ..Nation::default()
            };
            db.world_request(&WorldRequest::Rulers(Request::Commit(
                WORLD,
                Box::new(Change {
                    nation: Some((
                        1,
                        NationRows {
                            nation,
                            ..NationRows::default()
                        },
                    )),
                    ..Change::default()
                }),
            )))
            .unwrap();
        },
    )
    .await;
    let (mut alice, _, _) = enter(&social, 0).await;
    let rain = || p::RulerCommand {
        weather: Some(7),
        ..order(King::Weather)
    };
    king(&mut alice, rain(), Code::Ok).await;
    social.war_tick().await.unwrap();
    king(&mut alice, rain(), Code::Already).await;
    // `weather_minutes` (1) later it is over.
    clock.set(NOW + 60);
    social.war_tick().await.unwrap();
    king(&mut alice, rain(), Code::Ok).await;
    social.world.harness.shutdown().await.unwrap();
}

/// WAR-093: only the ruler commands (`not_ruler`). Each command's own fields must be given and in
/// range (`invalid`; a prize of nothing is `limit`); a prize goes to a character of the nation
/// (`not_found`) and, with the rule's cost, must fit in the treasury (`not_enough_treasury`).
/// Weather already set is `already`; a royal order longer than its bound is `invalid`. Each
/// command pays `ruler_command_cost` from the treasury, a prize pays its amount to the winner's
/// money, and a royal order reaches the nation as a notice with its text.
#[tokio::test]
async fn war_093_ruler_commands_check_fields_pay_costs_and_take_effect() {
    use p::RulerCommandKind as King;
    let _timed = Timed::start("war_093");
    let players: [Player; 4] = [("Alice", 1, 1), ("Bobby", 1, 1), ("Cedar", 1, 1), ("Admin", 1, 1)];
    let rules = r#"return {
        ruler_command_cost = function(command, rate, amount)
            if command == "coin_event" then assert(rate == 2); return 2 end
            if command == "exp_event" then assert(rate == 10); return 3 end
            if command == "prize" then assert(amount > 0); return 4 end
            if command == "weather" then return 5 end
            if command == "royal_order" then return 6 end
            return 0
        end,
    }"#;
    let (social, _clock) = launch_content(
        content().rules(rules),
        &players,
        |_, _| (),
        |db, ids| {
            use cs_storage::rulers::{Change, Nation, NationRows, Request};
            use cs_storage::world::WorldRequest;
            let nation = Nation {
                ruler: Some(ids[0]),
                treasury: 900,
                term_started: NOW,
                ..Nation::default()
            };
            db.world_request(&WorldRequest::Rulers(Request::Commit(
                WORLD,
                Box::new(Change {
                    nation: Some((
                        1,
                        NationRows {
                            nation,
                            ..NationRows::default()
                        },
                    )),
                    ..Change::default()
                }),
            )))
            .unwrap();
        },
    )
    .await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let (mut bobby, _, _) = enter(&social, 1).await;
    let (mut cedar, _, _) = enter(&social, 2).await;
    let funds = npcs[&8];

    king(
        &mut bobby,
        p::RulerCommand {
            rate: Some(2),
            ..order(King::CoinEvent)
        },
        Code::NotRuler,
    )
    .await;
    for (request, code) in [
        (
            p::RulerCommand {
                rate: Some(99),
                ..order(King::CoinEvent)
            },
            Code::Invalid,
        ),
        (
            p::RulerCommand {
                rate: Some(2),
                ..order(King::CoinEvent)
            },
            Code::Ok,
        ),
        (
            p::RulerCommand {
                rate: Some(10),
                ..order(King::ExpEvent)
            },
            Code::Ok,
        ),
        (
            p::RulerCommand {
                amount: Some(10),
                name: Some("Nobody".into()),
                ..order(King::Prize)
            },
            Code::NotFound,
        ),
        (
            p::RulerCommand {
                amount: Some(0),
                name: Some("Bobby".into()),
                ..order(King::Prize)
            },
            Code::Limit,
        ),
        (
            p::RulerCommand {
                amount: Some(1_000),
                name: Some("Bobby".into()),
                ..order(King::Prize)
            },
            Code::NotEnoughTreasury,
        ),
        (
            p::RulerCommand {
                amount: Some(10),
                name: Some("Bobby".into()),
                ..order(King::Prize)
            },
            Code::Ok,
        ),
        (
            p::RulerCommand {
                weather: Some(8),
                ..order(King::Weather)
            },
            Code::Invalid,
        ),
        (
            p::RulerCommand {
                weather: Some(7),
                ..order(King::Weather)
            },
            Code::Ok,
        ),
        (
            p::RulerCommand {
                weather: Some(7),
                ..order(King::Weather)
            },
            Code::Already,
        ),
        (
            p::RulerCommand {
                text: Some("x".repeat(101)),
                ..order(King::RoyalOrder)
            },
            Code::Invalid,
        ),
    ] {
        king(&mut alice, request, code).await;
    }
    let broadcast = "Hold your ground. ".repeat(5) + "Stay here.";
    king(
        &mut alice,
        p::RulerCommand {
            text: Some(broadcast.clone()),
            ..order(King::RoyalOrder)
        },
        Code::Ok,
    )
    .await;
    // Q-1721: `prize` and `royal_order` in their declared order (WAR-110).
    let S::Notice(prize) = next(
        &mut cedar,
        |m| matches!(m, S::Notice(row) if row.text.as_deref() == Some("war.prize")),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        prize.args,
        declared_args::args(
            declared_args::war("prize"),
            &[
                ("amount", "10"),
                ("name", "Bobby"),
                ("nation", "@nation.one"),
                ("war", "@war.test"),
            ]
        )
    );
    let S::Notice(notice) = next(
        &mut cedar,
        |m| matches!(m, S::Notice(row) if row.text.as_deref() == Some("war.order")),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(notice.literal.as_deref(), Some(broadcast.as_str()));
    assert_eq!(
        notice.args,
        declared_args::args(
            declared_args::war("royal_order"),
            &[("nation", "@nation.one"), ("war", "@war.test")]
        )
    );
    // 900 less the costs 2 + 3 + 4 + 5 + 6 and the prize of 10.
    open(&mut alice, funds, p::RulerWindow::Treasury).await;
    assert_eq!(
        treasury(&mut alice, funds, Treasury::Check, None, None, Code::Ok)
            .await
            .amount,
        Some(870)
    );
    let bobby_money = social
        .harness
        .storage()
        .load_character(social.ids[1])
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .state
        .money;
    assert_eq!(bobby_money, 110);
    social.world.harness.shutdown().await.unwrap();
}

/// The treasury `bot` reads through the treasury NPC `npc`.
async fn purse(bot: &mut Bot, npc: u32) -> u64 {
    treasury(bot, npc, Treasury::Check, None, None, Code::Ok)
        .await
        .amount
        .unwrap()
}

/// WAR-093, WAR-094 (Q-2557): an op reads only its own fields. A treasury op given a stray
/// `rate` and `text` answers and acts exactly as without them (a missing own field is still
/// `invalid`), and a `RulerCommand` given the fields its command doesn't use is carried out as
/// without them: the same code, the same cost (the cost rule never sees a stray field) and the
/// same effect.
#[tokio::test]
async fn war_093_094_q2557_a_stray_rate_or_text_is_ignored() {
    use p::RulerCommandKind as King;
    let _timed = Timed::start("war_094_q2557");
    let players: [Player; 4] = [("Alice", 1, 1), ("Bobby", 1, 1), ("Cedar", 1, 1), ("Admin", 1, 1)];
    // A field its command doesn't own would make the command cost more than the treasury holds.
    let rules = r#"return {
        ruler_command_cost = function(command, rate, amount)
            local rated = command == "coin_event" or command == "exp_event" or command == "weather"
            if (rate ~= nil and not rated) or (amount ~= nil and command ~= "prize") then
                return 100000
            end
            return 1
        end,
    }"#;
    let (social, _clock) = launch_content(
        content().rules(rules),
        &players,
        |_, _| (),
        |db, ids| {
            use cs_storage::rulers::{Change, Nation, NationRows, Request};
            use cs_storage::world::WorldRequest;
            let nation = Nation {
                ruler: Some(ids[0]),
                treasury: 900,
                term_started: NOW,
                ..Nation::default()
            };
            db.world_request(&WorldRequest::Rulers(Request::Commit(
                WORLD,
                Box::new(Change {
                    nation: Some((
                        1,
                        NationRows {
                            nation,
                            ..NationRows::default()
                        },
                    )),
                    ..Change::default()
                }),
            )))
            .unwrap();
        },
    )
    .await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let (mut bobby, _, _) = enter(&social, 1).await;
    let funds = npcs[&8];
    open(&mut alice, funds, p::RulerWindow::Treasury).await;
    let stray = Some("stray");

    // The reading ops answer the same with and without the stray fields.
    for op in [Treasury::Check, Treasury::Rate, Treasury::Introduction] {
        let plain = treasury(&mut alice, funds, op, None, None, Code::Ok).await;
        let strayed = treasury(&mut alice, funds, op, Some(9), stray, Code::Ok).await;
        assert_eq!(strayed, plain, "{op:?}");
    }
    let introduction = treasury(&mut alice, funds, Treasury::Introduction, None, None, Code::Ok)
        .await
        .text;
    // `set_rate` with a stray `text` sets the rate and leaves the introduction.
    let strayed = treasury(&mut alice, funds, Treasury::SetRate, Some(5), stray, Code::Ok).await;
    let plain = treasury(&mut alice, funds, Treasury::SetRate, Some(5), None, Code::Ok).await;
    assert_eq!(strayed, plain);
    assert_eq!(
        treasury(&mut alice, funds, Treasury::Introduction, None, None, Code::Ok)
            .await
            .text,
        introduction
    );
    // `write_introduction` with a stray `rate` writes the text and leaves the rate.
    let strayed = treasury(
        &mut alice,
        funds,
        Treasury::WriteIntroduction,
        Some(9),
        Some("Welcome"),
        Code::Ok,
    )
    .await;
    let plain = treasury(
        &mut alice,
        funds,
        Treasury::WriteIntroduction,
        None,
        Some("Welcome"),
        Code::Ok,
    )
    .await;
    assert_eq!(strayed, plain);
    let rate = treasury(&mut alice, funds, Treasury::Rate, Some(9), stray, Code::Ok).await;
    assert_eq!(rate.rate, Some(5));
    let text = treasury(
        &mut alice,
        funds,
        Treasury::Introduction,
        Some(9),
        stray,
        Code::Ok,
    )
    .await;
    assert_eq!(text.text.as_deref(), Some("Welcome"));
    // A missing own field is still invalid, whatever else the op carries.
    treasury(&mut alice, funds, Treasury::SetRate, None, stray, Code::Invalid).await;
    treasury(
        &mut alice,
        funds,
        Treasury::WriteIntroduction,
        Some(9),
        None,
        Code::Invalid,
    )
    .await;
    assert_eq!(purse(&mut alice, funds).await, 900);

    // Each command, without and then with every field it doesn't own: both pay the same.
    let strays = |command: p::RulerCommand| p::RulerCommand {
        rate: command.rate.or(Some(9)),
        name: command.name.or(Some("Cedar".into())),
        amount: command.amount.or(Some(7)),
        weather: command.weather.or(Some(7)),
        text: command.text.or(Some("stray".into())),
        ..command
    };
    let commands = [
        p::RulerCommand {
            rate: Some(2),
            ..order(King::CoinEvent)
        },
        p::RulerCommand {
            rate: Some(10),
            ..order(King::ExpEvent)
        },
        p::RulerCommand {
            name: Some("Bobby".into()),
            amount: Some(10),
            ..order(King::Prize)
        },
        p::RulerCommand {
            text: Some("Hold".into()),
            ..order(King::RoyalOrder)
        },
    ];
    for command in commands {
        let kind = command.command;
        let before = purse(&mut alice, funds).await;
        king(&mut alice, command.clone(), Code::Ok).await;
        let plain = purse(&mut alice, funds).await;
        king(&mut alice, strays(command), Code::Ok).await;
        let strayed = purse(&mut alice, funds).await;
        assert_eq!(before - plain, plain - strayed, "{kind:?}");
    }
    // 900 less 1 + 1 (coin), 1 + 1 (experience), 11 + 11 (prize) and 1 + 1 (order).
    assert_eq!(purse(&mut alice, funds).await, 872);
    // Weather runs once (a second is `already`): with the fields it doesn't own it pays 1 and
    // sets the weather, so the plain command after it is `already`.
    let rain = p::RulerCommand {
        weather: Some(7),
        ..order(King::Weather)
    };
    king(&mut alice, strays(rain.clone()), Code::Ok).await;
    assert_eq!(purse(&mut alice, funds).await, 871);
    king(&mut alice, rain, Code::Already).await;
    for _ in 0..2 {
        let S::Notice(notice) = next(
            &mut bobby,
            |m| matches!(m, S::Notice(row) if row.text.as_deref() == Some("war.order")),
        )
        .await
        else {
            unreachable!()
        };
        assert_eq!(notice.literal.as_deref(), Some("Hold"));
    }
    let bobby_money = social
        .harness
        .storage()
        .load_character(social.ids[1])
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .state
        .money;
    assert_eq!(bobby_money, 120);
    social.world.harness.shutdown().await.unwrap();
}

async fn map(
    bot: &mut Bot,
    npc: u32,
    op: p::MapVoteRequestOp,
    zone: Option<u16>,
    code: Code,
) -> p::MapVoteReply {
    let expected = match op {
        p::MapVoteRequestOp::Time => p::MapVoteReplyOp::Time,
        p::MapVoteRequestOp::Maps => p::MapVoteReplyOp::Maps,
        p::MapVoteRequestOp::Vote => p::MapVoteReplyOp::Vote,
    };
    let S::MapVoteReply(reply) = send(
        bot,
        C::MapVoteRequest(p::MapVoteRequest { npc, op, zone }),
        |m| matches!(m, S::MapVoteReply(row) if row.op == expected),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(reply.code, code, "{op:?} {zone:?}: {reply:?}");
    reply
}

/// WAR-095: the map vote window opens from an NPC menu. In the daily period a voter of the war's
/// nations whom `map_voter` admits votes once (`already`) for one of the vote's zones
/// (`not_allowed` otherwise); the tally counts each zone's votes. After the period closes a vote
/// is `not_open`, and the next period starts with no votes.
#[tokio::test]
async fn war_095_map_vote_period_voters_tally_and_reset() {
    use p::MapVoteRequestOp as Map;
    let _timed = Timed::start("war_095");
    let players: [Player; 4] = [("Alice", 1, 1), ("Liam", 1, 1), ("Enemy", 2, 1), ("Admin", 1, 1)];
    let profile = PROFILE.replacen(
        "item = 2002\n",
        "item = 2002\nmap_vote = { war = 7, zones = [1, 2], opens = 0, closes = 43200 }\n",
        1,
    );
    let content = content()
        .part("war", &profile)
        .rules("return { map_voter = function(character, place) return character.name ~= \"Liam\" end }");
    let (social, clock) = launch_content(content, &players, |_, _| (), |_, _| ()).await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let (mut liam, _, _) = enter(&social, 1).await;
    let (mut enemy, _, _) = enter(&social, 2).await;
    let vote = npcs[&9];

    for bot in [&mut alice, &mut liam, &mut enemy] {
        bot.interact(vote).unwrap();
        next(bot, |m| matches!(m, S::NpcMenu(row) if row.npc == vote)).await;
        bot.npc_menu_choice(vote, 1, 0).unwrap();
        next(
            bot,
            |m| matches!(m, S::MapVoteReply(row) if row.op == p::MapVoteReplyOp::Open && row.code == Code::Ok),
        )
        .await;
    }
    let time = map(&mut alice, vote, Map::Time, None, Code::Ok).await;
    assert_eq!(time.closes_in, Some(12 * 3600));
    map(&mut alice, vote, Map::Vote, Some(3), Code::NotAllowed).await;
    map(&mut liam, vote, Map::Vote, Some(1), Code::NotAllowed).await;
    let mine = map(&mut alice, vote, Map::Vote, Some(1), Code::Ok).await;
    assert_eq!(mine.voted, Some(1));
    map(&mut enemy, vote, Map::Vote, Some(2), Code::Ok).await;
    map(&mut alice, vote, Map::Vote, Some(2), Code::Already).await;
    let tally = map(&mut alice, vote, Map::Maps, None, Code::Ok).await;
    assert_eq!(
        tally
            .zones
            .iter()
            .map(|row| (row.zone, row.votes))
            .collect::<Vec<_>>(),
        [(1, 1), (2, 1)]
    );
    assert_eq!(tally.voted, Some(1));

    clock.set(NOW + 12 * HOUR);
    map(&mut enemy, vote, Map::Vote, Some(1), Code::NotOpen).await;
    clock.set(NOW + 25 * HOUR);
    let empty = map(&mut alice, vote, Map::Maps, None, Code::Ok).await;
    assert_eq!(empty.voted, None);
    assert!(empty.zones.iter().all(|row| row.votes == 0), "{empty:?}");
    map(&mut alice, vote, Map::Vote, Some(2), Code::Ok).await;
    social.world.harness.shutdown().await.unwrap();
}

/// WAR-094 (engine#216): an unsaved NPC sale (the item gone and 300 more money in memory only),
/// then the ruler collects the fund of 10 at once: storage as a stop would load it has the item
/// gone and 410.
#[tokio::test]
async fn war_094_a_collected_fund_keeps_an_unsaved_sale() {
    let _timed = Timed::start("war_094_unsaved_sale");
    let players: [Player; 4] = [("Alice", 1, 1), ("Bobby", 1, 1), ("Cedar", 1, 1), ("Admin", 1, 1)];
    let (social, _clock) = launch_content(
        selling(content()),
        &players,
        |index, state| {
            if index == 0 {
                fill_bag(state);
            }
        },
        |db, ids| {
            use cs_storage::rulers::{Change, Nation, NationRows, Request};
            use cs_storage::world::WorldRequest;
            let nation = Nation {
                ruler: Some(ids[0]),
                fund: 10,
                term_started: NOW,
                ..Nation::default()
            };
            db.world_request(&WorldRequest::Rulers(Request::Commit(
                WORLD,
                Box::new(Change {
                    nation: Some((
                        1,
                        NationRows {
                            nation,
                            ..NationRows::default()
                        },
                    )),
                    ..Change::default()
                }),
            )))
            .unwrap();
        },
    )
    .await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let id = social.ids[0];
    assert_eq!(sell(&social, &mut alice, npcs[&10], id).await, 100);
    let funds = npcs[&8];
    assert!(open(&mut alice, funds, p::RulerWindow::Treasury).await.is_ruler);
    let collected = treasury(&mut alice, funds, Treasury::Collect, None, None, Code::Ok).await;
    assert_eq!(collected.amount, Some(10));
    kept(&social, id, 410).await;
    drop(alice);
    social.world.end().await;
}

/// WAR-042 (engine#216): an unsaved NPC sale, then a GM's award of national points at once (a
/// war payout that writes the money it holds): storage as a stop would load it has the item gone
/// and 400.
#[tokio::test]
async fn war_042_a_points_award_keeps_an_unsaved_sale() {
    let _timed = Timed::start("war_042_unsaved_sale");
    let players: [Player; 4] = [("Alice", 1, 1), ("Bobby", 1, 1), ("Cedar", 1, 1), ("Admin", 1, 1)];
    let (social, _clock) = launch_content(
        selling(content()),
        &players,
        |index, state| {
            if index == 0 {
                fill_bag(state);
            }
        },
        |_, _| (),
    )
    .await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let (mut gm, _, _) = enter(&social, 3).await;
    let id = social.ids[0];
    assert_eq!(sell(&social, &mut alice, npcs[&10], id).await, 100);
    let points = social.saved(id).await.standing.points;
    assert!(gm_reply(&mut gm, "points Alice 5").await.ok);
    kept(&social, id, 400).await;
    assert_ne!(social.saved(id).await.standing.points, points);
    drop((alice, gm));
    social.world.end().await;
}

/// WAR-094: with `ruler.item_limit = bag` the ruler item is refused `already` only while the
/// exact `ruler.item` is in a bag place: another item in the bag does not count, and the item
/// granted then does.
#[tokio::test]
async fn war_094_a_bag_item_limit_counts_only_the_ruler_item_in_the_bag() {
    let _timed = Timed::start("war_094_bag_item_limit");
    let players: [Player; 4] = [("Alice", 1, 1), ("Bobby", 1, 1), ("Cedar", 1, 1), ("Admin", 1, 1)];
    let profile = PROFILE.replacen("item = 2002\n", "item = 2002\nitem_limit = \"bag\"\n", 1);
    let (social, _clock) = launch_content(
        content().part("war", &profile),
        &players,
        |index, state| {
            if index == 0 {
                // Another item (2001) in bag place 3.
                fill_bag(state);
            }
        },
        |_, _| (),
    )
    .await;
    let (mut gm, _, _) = enter(&social, 3).await;
    let (mut alice, _, npcs) = enter(&social, 0).await;
    let funds = npcs[&8];
    assert!(gm_reply(&mut gm, "ruler set 1 Alice").await.ok);
    open(&mut alice, funds, p::RulerWindow::Treasury).await;
    treasury(&mut alice, funds, Treasury::RulerItem, None, None, Code::Ok).await;
    // The grant's write keeps the bag: the other item and the ruler item are both stored.
    let saved = social.saved(social.ids[0]).await;
    let items: Vec<_> = saved.inventory.iter().map(|slot| slot.item.item).collect();
    assert!(items.contains(&2001) && items.contains(&2002), "{items:?}");
    treasury(&mut alice, funds, Treasury::RulerItem, None, None, Code::Already).await;
    drop((gm, alice));
    social.world.end().await;
}
