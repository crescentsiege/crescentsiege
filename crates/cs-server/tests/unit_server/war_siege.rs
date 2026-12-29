//! Castles, the siege, administration, lists and cloaks on the running server (specs/4A
//! WAR-100 to WAR-106): ports of `tests/zone/war_siege.rs`. Storage is seeded through the
//! storage's own writers; the war clock is a stepped test clock, and zone and war ticks run when
//! a test steps them.

use std::collections::BTreeMap;
use std::sync::Arc;

use cs_bot::proto::{self as p, ClientMessage as C, ServerMessage as S, SiegeOp as Op, WkcCode as Code};
use cs_storage::castles::{Castle, CastleCommit, SiegeApplicant};
use cs_storage::{SqliteStorage, Storage};

use super::clans::{Player, Social, seed_clan_with};
use super::unsaved_sale::{fill_bag_saved, kept, sell, selling};
use super::war_life::next;
use super::*;

const SIEGE: &str = r#"
[[war]]
id=7
name="war.siege"
kind="siege"
zones=[2]
max_minutes=1
closing=[{at=0, action="decide"},{at=0, action="banish"},{at=0, action="end"}]
notices={capture="war.castle_capture"}
[[castle.definitions]]
id=1
name="castle.keep"
war=7
objective=3
towns=[[1],[2]]
fee=30
challengers=1
fee_step=10
rate_default=7
fee_zones=[2]
"#;

/// Zone 1 after its start line: the castle guard (template 7), a menu NPC whose one choice is
/// `castle_admin` for castle 1 (8), the cloak seller (9), a warp-list NPC (11) whose one warp
/// (price 5) goes to the keep, and a shop (12).
const SERVICES: &str = r#"
[[spawn]]
template=7
position=[4,0,5]
[[spawn]]
template=8
position=[4,0,6]
[[spawn]]
template=9
position=[5,0,5]
[[spawn]]
template=11
position=[6,0,5]
[[spawn]]
template=12
position=[5,0,4]
[[warp]]
id=1
group=1
price=5
to_zone=2
to_position=[24,0.875,24]
"#;

/// Zone 2, the keep: the castle monument (template 10, objective 100 of war 7).
const KEEP: &str = r#"
format=1
start={position=[24,0.875,24],heading=0}
[[spawn]]
template=10
position=[25,0.875,24]
objective=100
war=7
respawn=0.5
"#;

const RULES: &str = r#"return {
    siege_assault=function(castle, clan) return castle.id == 1 and clan.id > 0 end,
    shop_tax=function(character, shop, tax)
        assert(tax.kind == "castle")
        return tax.rate
    end,
    hit_chance=function() return "normal" end,
    damage=function() return {hp=100,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end,
}"#;

const ITEMS: &str = "[[row]]\nid=1001\nname='item.test_blade'\ncategory='weapon'\nslots=[0]\n\
                     [[row]]\nid=2001\nname='item.test_supply'\ncategory='other'\nstack_max=100";

fn content(palette: &str, siege: &str) -> Content {
    let zones = String::from_utf8(
        cs_testdata::build_files()
            .unwrap()
            .remove("tables/zones.toml")
            .unwrap(),
    )
    .unwrap()
    .replacen("id = 1\n", "id = 1\nhome_nation=1\ntax_castle=1\ntax_town=0\n", 1);
    let mut cloaks = String::new();
    for id in 1..=7 {
        cloaks.push_str(&format!("[[row]]\nid={id}\nplug_model={id}\n"));
    }
    Content::new()
        .part(
            "war",
            &format!("{siege}\n[cloaks]\ntint_min_tier=2\ntint_points=4"),
        )
        .part("social", &format!("[clans]\ncloak_palette={palette}"))
        .part("npc", "corpse_time=0.0")
        .file("tables/zones.toml", &zones)
        .zone(SERVICES)
        .file("zones/synthetic-second.cszsrv", KEEP)
        .templates(
            "[[row]]\nid=7\nkind='npc'\nattackable=false\n[[row]]\nid=8\nkind='npc'\nattackable=false\n\
             [[row]]\nid=9\nkind='npc'\nattackable=false\n[[row]]\nid=10\nnation=2\n\
             [[row]]\nid=11\nkind='npc'\nattackable=false\n[[row]]\nid=12\nkind='npc'\nattackable=false\n\
             [[row]]\nid=13\nkind='npc'\nattackable=false",
        )
        .file(
            "tables/npc_combat.csv",
            "id,hp_max,feature,aggression,menu,talk,talk_arg,shop\n7,20,castle_guard,peaceful,,auto,0,\n\
             8,20,,peaceful,1,auto,0,\n9,20,cloaks,peaceful,,auto,0,\n10,20,,peaceful,,auto,0,\n\
             11,20,,peaceful,,warp_list,1,\n12,20,,peaceful,,auto,0,1\n13,100,,peaceful,,none,0,\n",
        )
        .file("tables/shops.toml", "[[row]]\nid=1")
        .file(
            "tables/shop_items.toml",
            "[[row]]\nshop=1\nitem=2001\npage=0\nplace=0\nprice=100",
        )
        .file("tables/items.toml", ITEMS)
        .file(
            "tables/inventory_areas.toml",
            "[[row]]\nid=0\nkey='worn'\nkind='worn'\n[[row]]\nid=1\nkey='bag'\nkind='bag'\nsize=4",
        )
        .file(
            "tables/npc_menus.toml",
            "[[row]]\nid=1\nchoices=[{control='castle_admin',action='castle_admin',arg=1}]",
        )
        .file("tables/hostility.toml", "[[row]]\nid=3\nplayers='not_alliance'")
        .file(
            "tables/war_objectives.csv",
            "id,war,index,kind,zone,link,nation\n1,7,3,monument,2,100,2",
        )
        .file("tables/clan_tiers.toml", "[[row]]\nid=1\n[[row]]\nid=2")
        .file("tables/clan_cloaks.toml", &cloaks)
        .file(
            "tables/clan_cloak_prices.csv",
            "cloak,price,clan_points,min_tier,max_grade,owner_only,listed\n1,25,0,1,0,false,true\n\
             2,0,12,2,0,false,true\n3,0,0,1,0,false,false\n4,0,0,1,0,true,true\n5,0,80,1,0,false,true\n\
             6,1000,0,1,0,false,true\n7,0,9223372036854775807,1,0,false,true",
        )
        .rules(RULES)
}

/// The players (each at (4, 0, 4) of zone 1 with 100 money), the first an administrator, after
/// `prepare` wrote the storage. With `siege`, the war clock is a test clock at `clock` and castle
/// 1's schedule is Thursday 00:00 (registration), 00:01 (cutoff) and 00:02 (start).
async fn launch(
    content: Content,
    players: &[Player],
    siege: Option<i64>,
    prepare: impl FnOnce(&SqliteStorage, &[CharId]) + Send + 'static,
) -> (Social, Option<Arc<cs_storage::ManualClock>>) {
    let mut clock = None;
    let social = Social::launch_with(
        content,
        players,
        move |db, ids| {
            let admin = db.load_character(ids[0]).unwrap().unwrap();
            db.set_gm_level(admin.account_id.unwrap(), GmLevel::Administrator)
                .unwrap();
            prepare(db, ids);
        },
        |config| {
            config.limits.rate_war_burst = 64;
            config.limits.rate_items_burst = 64;
            if let Some(time) = siege {
                clock = Some(config.war.set_clock_for_test(time));
                config.war.siege.insert(
                    1,
                    cs_server::config::SiegeSchedule::new((4, "00:00"), (4, "00:01"), (4, "00:02")).unwrap(),
                );
            }
        },
    )
    .await;
    (social, clock)
}

fn set_money(db: &SqliteStorage, id: CharId, money: u64) {
    let mut character = db.load_character(id).unwrap().unwrap();
    character.state.money = money;
    db.save_character_state(id, &character.state).unwrap();
}

/// A clan of `ids` whose stored ranking, tier and points are set.
fn clan(db: &SqliteStorage, ids: &[CharId], name: &str, ranking: u16, tier: u8, points: u64) -> u32 {
    seed_clan_with(db, ids, name, |clan, _| {
        clan.ranking = ranking;
        clan.tier = tier;
        clan.points = points;
    })
}

/// Enter as `name` (player `index`): castle 1's `CastleOwner` arrives before `ZoneEntered`
/// (WAR-102). The NPCs of the zone by template.
async fn join(social: &Social, name: &str, index: usize) -> (Bot, BTreeMap<u32, u32>) {
    let (bot, _, zone) = join_entry(social, name, index).await;
    (
        bot,
        zone.entities
            .into_iter()
            .filter(|entity| entity.kind != p::EntityKind::Player)
            .map(|entity| (entity.template, entity.id))
            .collect(),
    )
}

/// As [`join`], with the character's entity and what arrived while the zone loaded.
async fn join_entry(social: &Social, name: &str, index: usize) -> (Bot, EntityId, cs_bot::ZoneEntry) {
    let (mut bot, _) = social.world_session(name).await;
    let enter = bot.select_character(social.ids[index].0).await.unwrap();
    let S::CastleOwner(owner) = next(&mut bot, |m| matches!(m, S::CastleOwner(_))).await else {
        unreachable!()
    };
    assert_eq!(owner.castle, 1);
    let zone = bot.zone_ready(enter.zone).await.unwrap();
    (bot, enter.entity, zone)
}

async fn open(bot: &mut Bot, npc: u32, window: p::SiegeWindow) {
    bot.interact(npc).unwrap();
    if window == p::SiegeWindow::Administration {
        let S::NpcMenu(menu) = next(bot, |m| matches!(m, S::NpcMenu(_))).await else {
            unreachable!()
        };
        bot.send(C::NpcMenuChoice(p::NpcMenuChoice {
            npc,
            menu: menu.menu,
            choice: 0,
        }))
        .unwrap();
    }
    next(
        bot,
        |m| matches!(m, S::SiegeOpen(open) if open.npc == npc && open.castle == 1 && open.window == window),
    )
    .await;
}

fn request(npc: u32, op: Op) -> p::SiegeRequest {
    p::SiegeRequest {
        npc,
        castle: 1,
        op,
        town: None,
        rate: None,
        fee: None,
    }
}

/// The reply to `request`: its op and `code`, and no fee on a refusal.
async fn ask(bot: &mut Bot, request: p::SiegeRequest, code: Code) -> p::SiegeReply {
    let op = request.op;
    bot.send(C::SiegeRequest(request)).unwrap();
    let S::SiegeReply(reply) = next(bot, |m| matches!(m, S::SiegeReply(_))).await else {
        unreachable!()
    };
    assert_eq!((reply.op, reply.code), (op, code), "{reply:?}");
    if code != Code::Ok {
        assert_eq!(reply.fee, None);
    }
    reply
}

async fn money(social: &Social, index: usize) -> u64 {
    social.saved(social.ids[index]).await.money
}

/// The next message `bot` is sent that `matches`; while none is waiting, the clocks move 100 ms
/// and a zone tick and a war tick run.
#[track_caller]
fn ticking<'a>(
    social: &'a Social,
    bot: &'a mut Bot,
    matches: impl Fn(&S) -> bool + 'a,
) -> impl std::future::Future<Output = S> + 'a {
    let caller = std::panic::Location::caller();
    async move {
        let mut seen = std::collections::VecDeque::new();
        let found = timeout(WATCHDOG, async {
            loop {
                // Take what has arrived; a step is never cut short, so the war tick cannot be
                // dropped halfway through a settlement.
                while let Ok(message) = timeout(Duration::from_millis(5), bot.recv()).await {
                    let message = message.unwrap();
                    if matches(&message) {
                        return message;
                    }
                    if seen.len() == 8 {
                        seen.pop_front();
                    }
                    seen.push_back(message);
                }
                social.advance(Duration::from_millis(100)).await.unwrap();
                social.tick(1).await.unwrap();
                social.war_tick().await.unwrap();
            }
        })
        .await;
        found.unwrap_or_else(|_| panic!("no matching message at {caller} after {seen:?}"))
    }
}

const MONUMENT_PRESENT: u8 = 1 << 3;
const MONUMENT_HOSTILE: u8 = 1 << 4;
const MONUMENT_MASK: u8 = MONUMENT_PRESENT | MONUMENT_HOSTILE;

fn monument_flags(message: &S, monument: u32, flags: u8) -> bool {
    matches!(message, S::EntityStanding(update)
        if update.id == monument && update.standing.flags & MONUMENT_MASK == flags)
}

async fn buy(bot: &mut Bot, npc: u32, cloak: u16, colour: u32, code: Code) {
    bot.send(C::CloakBuy(p::CloakBuy { npc, cloak, colour })).unwrap();
    let S::CloakResult(result) = next(bot, |m| matches!(m, S::CloakResult(_))).await else {
        unreachable!()
    };
    assert_eq!((result.cloak, result.code), (cloak, code));
}

/// WAR-100 to WAR-104, WAR-106: the GM sets the owner (`CastleOwner` to everyone); outside the
/// window `apply` is `not_open`; the lists (schedule, defenders); in the window the owner's clan
/// (`not_allowed`), a non-chief (`not_leader`) and a clan-less player (`not_member`) may not apply,
/// a cancel without an application is `nothing`, an unauthorised `assault` `not_allowed`, an
/// extra field `invalid`; applications pay the fee once (`already`), a cancel refunds nothing.
/// The owner's chief sets a town rate (≤ `rate_max`) and the entry fee (multiples of `fee_step`,
/// at most 2⁶³ − 1). At the cutoff the best-ranked applicant is chosen and the other refunded by
/// letter for the exact fee. At the start the war opens: a clan not chosen may not enter, the
/// entry fee is paid on entering the keep (`not_enough_money` refuses), the monument carries the
/// per-player hostility override (and again after a clan change); the challenger's capture makes
/// its clan the holder, and at `decide` the owner: `CastleOwner`, rates reset to `rate_default`,
/// the collected entry fee, `collect` (`money_limit`), and the old owner loses the admin window.
#[tokio::test]
async fn war_100_to_104_106_registration_siege_ownership_and_administration() {
    let _timed = Timed::start("war_100_104");
    let players: [Player; 8] = [
        ("Admin", 1, 1),
        ("Owner", 1, 1),
        ("Loser", 1, 1),
        ("Winner", 1, 1),
        ("Member", 1, 1),
        ("Outsider", 1, 1),
        ("Dropout", 1, 1),
        ("Guardmate", 1, 1),
    ];
    let (social, clock) = launch(content("[]", SIEGE), &players, Some(-1), |db, ids| {
        clan(db, &[ids[1], ids[7]], "Bastion", 0, 1, 0);
        clan(db, &[ids[2]], "Ravens", 0, 1, 0);
        clan(db, &[ids[6]], "Sparrows", 0, 1, 0);
        set_money(db, ids[4], 5);
        set_money(db, ids[6], 50);
        clan(db, &[ids[3], ids[4]], "Falcons", 1, 1, 0);
    })
    .await;
    let clock = clock.unwrap();
    let (mut gm, _) = join(&social, "Admin", 0).await;
    let (mut owner, npcs) = join(&social, "Owner", 1).await;
    let (mut loser, _) = join(&social, "Loser", 2).await;
    let (mut winner, _) = join(&social, "Winner", 3).await;
    let (mut member, _) = join(&social, "Member", 4).await;
    let (mut outsider, _) = join(&social, "Outsider", 5).await;
    let (mut dropout, _) = join(&social, "Dropout", 6).await;
    let (mut guardmate, _) = join(&social, "Guardmate", 7).await;
    let guard = npcs[&7];
    let admin = npcs[&8];

    assert!(gm_reply(&mut gm, "castle owner 1 Bastion").await.ok);
    next(&mut winner, |m| {
        matches!(m, S::CastleOwner(owner) if owner.owner.as_ref().is_some_and(|clan| clan.name == "Bastion"))
    })
    .await;
    ask(&mut outsider, request(guard, Op::Apply), Code::NotAllowed).await;
    for bot in [
        &mut owner,
        &mut loser,
        &mut winner,
        &mut member,
        &mut outsider,
        &mut dropout,
    ] {
        open(bot, guard, p::SiegeWindow::Guard).await;
    }
    ask(&mut winner, request(guard, Op::Apply), Code::NotOpen).await;
    let schedule = ask(&mut winner, request(guard, Op::Schedule), Code::Ok)
        .await
        .schedule;
    assert_eq!(
        schedule.iter().map(|row| row.minute).collect::<Vec<_>>(),
        [0, 1, 2]
    );
    let defenders = ask(&mut winner, request(guard, Op::Defenders), Code::Ok).await;
    assert_eq!(defenders.clans[0].clan.name, "Bastion");

    // Registration: Thursday 00:00 (the Unix epoch) up to 00:01.
    clock.set(0);
    social.war_tick().await.unwrap();
    ask(&mut owner, request(guard, Op::Apply), Code::NotAllowed).await;
    ask(&mut member, request(guard, Op::Apply), Code::NotLeader).await;
    ask(&mut outsider, request(guard, Op::Apply), Code::NotMember).await;
    ask(&mut winner, request(guard, Op::Cancel), Code::Nothing).await;
    ask(&mut winner, request(guard, Op::Assault), Code::NotAllowed).await;
    let mut invalid = request(guard, Op::Apply);
    invalid.fee = Some(30);
    ask(&mut winner, invalid, Code::Invalid).await;
    let applied = ask(&mut loser, request(guard, Op::Apply), Code::Ok).await;
    assert_eq!(applied.fee, Some(30));
    let applied = ask(&mut winner, request(guard, Op::Apply), Code::Ok).await;
    assert_eq!(applied.fee, Some(30));
    ask(&mut winner, request(guard, Op::Apply), Code::Already).await;
    ask(&mut dropout, request(guard, Op::Apply), Code::Ok).await;
    let cancelled = ask(&mut dropout, request(guard, Op::Cancel), Code::Ok).await;
    assert_eq!(cancelled.fee, Some(30));
    ask(&mut dropout, request(guard, Op::Apply), Code::NotEnoughMoney).await;
    assert_eq!(money(&social, 6).await, 20);
    assert_eq!(money(&social, 3).await, 70);

    open(&mut owner, admin, p::SiegeWindow::Administration).await;
    ask(&mut owner, request(admin, Op::SetFee), Code::Invalid).await;
    ask(&mut owner, request(admin, Op::Collect), Code::Nothing).await;
    let mut rate = request(admin, Op::SetRate);
    rate.town = Some(0);
    rate.rate = Some(21);
    ask(&mut owner, rate.clone(), Code::Invalid).await;
    rate.rate = Some(17);
    assert_eq!(ask(&mut owner, rate, Code::Ok).await.rates[0].rate, 17);
    let mut fee = request(admin, Op::SetFee);
    fee.fee = Some(23);
    ask(&mut owner, fee.clone(), Code::Invalid).await;
    fee.fee = Some(i64::MAX as u64 + 3); // A multiple of ten beyond the WAR-106 cap.
    ask(&mut owner, fee.clone(), Code::Invalid).await;
    fee.fee = Some(20);
    assert_eq!(ask(&mut owner, fee, Code::Ok).await.fee, Some(20));

    // The cutoff: the ranked applicant is chosen, the other refunded by letter.
    clock.set(60);
    social.war_tick().await.unwrap();
    ask(&mut winner, request(guard, Op::Apply), Code::NotOpen).await;
    let castle = social.storage().castles(WORLD).unwrap().await.unwrap();
    assert!(castle[0].selected, "{castle:?}");
    let applicants = ask(&mut winner, request(guard, Op::Challengers), Code::Ok).await;
    assert_eq!(
        (applicants.applicants, applicants.chosen, applicants.own_listed),
        (2, 1, true)
    );
    loser.mail_list_request().unwrap();
    let S::MailList(mail) = next(&mut loser, |m| matches!(m, S::MailList(_))).await else {
        unreachable!()
    };
    assert_eq!(
        mail.letters
            .iter()
            .map(|letter| (letter.kind, letter.money))
            .collect::<Vec<_>>(),
        [(p::LetterKind::System, 30)]
    );
    loser
        .mail_take(p::MailTake {
            id: mail.letters[0].id,
        })
        .unwrap();
    next(
        &mut loser,
        |m| matches!(m, S::SocialResult(r) if r.action == p::SocialAction::MailTake && r.code == p::SocialCode::Ok),
    )
    .await;
    assert_eq!(money(&social, 2).await, 100);

    // The start: only the defenders and the chosen challenger enter, paying the entry fee.
    clock.set(120);
    social.war_tick().await.unwrap();
    next(
        &mut winner,
        |m| matches!(m, S::WarState(state) if state.war == 7 && state.state == p::WarPhase::Open),
    )
    .await;
    for bot in [&loser, &winner, &member, &owner, &guardmate] {
        bot.interact(npcs[&11]).unwrap();
    }
    next(&mut loser, |m| {
        matches!(m, S::WarpResult(result) if result.code == p::WarpCode::Siege && result.args == ["not_allowed"])
    })
    .await;
    next(
        &mut winner,
        |m| matches!(m, S::ZoneChange(change) if change.zone == 2),
    )
    .await;
    next(
        &mut winner,
        |m| matches!(m, S::CastleOwner(owner) if owner.castle == 1),
    )
    .await;
    next(&mut member, |m| {
        matches!(m, S::WarpResult(result) if result.code == p::WarpCode::Siege
            && result.args == ["not_enough_money"])
    })
    .await;
    // A defender in the castle town gets the override before it sees the monument.
    let S::EntityStanding(opening) = next(
        &mut owner,
        |m| matches!(m, S::EntityStanding(standing) if standing.standing.flags & MONUMENT_PRESENT != 0),
    )
    .await
    else {
        unreachable!()
    };
    let monument = opening.id;
    assert_eq!(opening.standing.flags & MONUMENT_MASK, MONUMENT_PRESENT);
    let winner_entry = winner.zone_ready(2).await.unwrap();
    assert_eq!(
        winner_entry.rules.as_ref().and_then(|rules| rules.hostility),
        Some(3)
    );
    assert_eq!(
        winner_entry
            .entities
            .iter()
            .find(|npc| npc.template == 10)
            .unwrap()
            .id,
        monument
    );
    assert!(
        winner_entry
            .war_events
            .iter()
            .any(|message| monument_flags(message, monument, MONUMENT_MASK))
    );
    for bot in [&mut owner, &mut guardmate] {
        next(bot, |m| matches!(m, S::ZoneChange(change) if change.zone == 2)).await;
        let defender_entry = bot.zone_ready(2).await.unwrap();
        assert!(defender_entry.war_events.iter().any(|message| monument_flags(
            message,
            monument,
            MONUMENT_PRESENT
        )));
    }
    // Leaving the defending clan makes the monument hostile to that player.
    assert!(gm_reply(&mut gm, "clan remove Guardmate").await.ok);
    ticking(&social, &mut guardmate, |m| {
        monument_flags(m, monument, MONUMENT_MASK)
    })
    .await;

    // 70 − 5 for the warp − 20 entry fee.
    assert_eq!(money(&social, 3).await, 45);
    winner.attack_start(monument).unwrap();
    ticking(
        &social,
        &mut winner,
        |m| matches!(m, S::WarObjectiveChange(change) if change.index == 3 && change.owner == 1),
    )
    .await;
    ticking(&social, &mut winner, |m| {
        monument_flags(m, monument, MONUMENT_PRESENT)
    })
    .await;
    ticking(&social, &mut owner, |m| {
        monument_flags(m, monument, MONUMENT_MASK)
    })
    .await;
    // WAR-102, Q-1721: the siege's `capture` notice ends with the holder's `{clan}`, in the
    // announcement's declared order (the objective row has no name).
    let S::Notice(capture) = next(
        &mut gm,
        |m| matches!(m, S::Notice(notice) if notice.text.as_deref() == Some("war.castle_capture")),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        capture.args,
        declared_args::args(
            declared_args::war("capture"),
            &[
                ("clan", "Falcons"),
                ("count", "1"),
                ("objective", ""),
                ("nation", "1"),
                ("war", "@war.siege"),
            ]
        )
    );
    assert!(gm_reply(&mut gm, "war close 7").await.ok);
    for bot in [&mut winner, &mut owner, &mut guardmate] {
        ticking(&social, bot, |m| monument_flags(m, monument, 0)).await;
    }
    ticking(&social, &mut owner, |m| {
        matches!(m, S::CastleOwner(owner) if owner.owner.as_ref().is_some_and(|clan| clan.name == "Falcons"))
    })
    .await;
    for bot in [&mut winner, &mut owner] {
        ticking(
            &social,
            bot,
            |m| matches!(m, S::ZoneChange(change) if change.zone == 1),
        )
        .await;
        bot.zone_ready(1).await.unwrap();
    }
    open(&mut owner, admin, p::SiegeWindow::Administration).await;
    open(&mut winner, admin, p::SiegeWindow::Administration).await;
    let tariff = ask(&mut winner, request(admin, Op::Tariff), Code::Ok).await;
    assert_eq!(
        tariff.rates.iter().map(|row| row.rate).collect::<Vec<_>>(),
        [7, 7]
    );
    assert_eq!((tariff.collected, tariff.fee), (Some(20), Some(20)));
    assert!(gm_reply(&mut gm, "money 1000000000000 Winner").await.ok);
    ask(&mut winner, request(admin, Op::Collect), Code::MoneyLimit).await;
    assert!(gm_reply(&mut gm, "money 45 Winner").await.ok);
    let collected = ask(&mut winner, request(admin, Op::Collect), Code::Ok).await;
    assert_eq!(collected.collected, Some(20));
    assert_eq!(money(&social, 3).await, 65);
    ask(&mut owner, request(admin, Op::Tariff), Code::NotAllowed).await;
    drop((gm, owner, loser, winner, member, outsider, dropout, guardmate));
    social.world.end().await;
}

async fn shop_quote(bot: &mut Bot, npc: u32, tax: i16, price: u64) {
    bot.interact(npc).unwrap();
    let S::ShopOpen(quote) = next(bot, |m| matches!(m, S::ShopOpen(row) if row.npc == npc)).await else {
        unreachable!()
    };
    assert_eq!((quote.tax_percent, quote.entries[0].price), (tax, price));
}

async fn buy_supply(bot: &mut Bot, npc: u32, seq: u16, price: u64, expected: p::ItemCode) {
    bot.send(C::ShopBuy(p::ShopBuy {
        seq,
        npc,
        shop: 1,
        item: 2001,
        count: 1,
        to: None,
        price,
        page: 0,
        place: 0,
    }))
    .unwrap();
    let S::ItemResult(reply) = next(bot, |m| matches!(m, S::ItemResult(row) if row.seq == seq)).await else {
        unreachable!()
    };
    assert_eq!(reply.code, expected);
}

/// WAR-103, WAR-102: a purchase in a castle town pays the town's rate (the `shop_tax` rule sees
/// the castle tax), added to the collected tax up to `tax_max`; a new owner resets the rates to
/// `rate_default` and the town's players get `ZoneRules` (an old quote is `price_changed`).
#[tokio::test]
async fn war_102_103_castle_town_tax_up_to_its_maximum_and_rate_reset() {
    let _timed = Timed::start("war_103_tax");
    let siege = SIEGE.replace("rate_default=7", "rate_default=7\ntax_max=25");
    let players: [Player; 4] = [
        ("Admin", 1, 1),
        ("Owner", 1, 1),
        ("Successor", 1, 1),
        ("Buyer", 1, 1),
    ];
    let (social, _) = launch(content("[]", &siege), &players, None, |db, ids| {
        clan(db, &[ids[1]], "Bastion", 0, 1, 0);
        clan(db, &[ids[2]], "Falcons", 0, 1, 0);
        set_money(db, ids[3], 600);
    })
    .await;
    let (mut gm, _) = join(&social, "Admin", 0).await;
    let (mut owner, npcs) = join(&social, "Owner", 1).await;
    let (mut buyer, _) = join(&social, "Buyer", 3).await;
    let (admin, shop) = (npcs[&8], npcs[&12]);
    assert!(gm_reply(&mut gm, "castle owner 1 Bastion").await.ok);
    open(&mut owner, admin, p::SiegeWindow::Administration).await;
    let mut rate = request(admin, Op::SetRate);
    rate.town = Some(0);
    rate.rate = Some(17);
    ask(&mut owner, rate, Code::Ok).await;

    let balances = || async {
        let state = social.saved(social.ids[3]).await;
        let count: u32 = state
            .inventory
            .iter()
            .filter(|slot| slot.item.item == 2001)
            .map(|slot| slot.item.count)
            .sum();
        let castle = social.storage().castles(WORLD).unwrap().await.unwrap();
        (state.money, count, castle[0].collected)
    };
    assert_eq!(balances().await, (600, 0, 0));
    shop_quote(&mut buyer, shop, 17, 117).await;
    buy_supply(&mut buyer, shop, 1, 117, p::ItemCode::Ok).await;
    assert_eq!(balances().await, (483, 1, 17));

    assert!(gm_reply(&mut gm, "castle owner 1 Falcons").await.ok);
    next(
        &mut buyer,
        |m| matches!(m, S::ZoneRules(row) if row.tax_percent == 7),
    )
    .await;
    buy_supply(&mut buyer, shop, 2, 117, p::ItemCode::PriceChanged).await;
    assert_eq!(balances().await, (483, 1, 17));
    shop_quote(&mut buyer, shop, 7, 107).await;
    buy_supply(&mut buyer, shop, 3, 107, p::ItemCode::Ok).await;
    assert_eq!(balances().await, (376, 2, 24));
    buy_supply(&mut buyer, shop, 4, 107, p::ItemCode::Ok).await;
    assert_eq!(balances().await, (269, 3, 25));
    drop((gm, owner, buyer));
    social.world.end().await;
}

/// WAR-105, WAR-106: `CloakList` offers a clan member every listed row, whatever the clan's
/// tier or castle (Q-2145); `CloakBuy` from a chief (`not_member`, `not_leader`) of a clan whose
/// tier allows the row and the colour (`level`), for a listed row a non-owner may buy
/// (`not_allowed`), with a palette colour (`not_allowed`), paying money (`not_enough_money`) and
/// clan points plus the colour's points (`not_enough_points`; a sum past 2⁶³ − 1 is `invalid`);
/// the current cloak only repaints, paying the colour alone. With and without a palette.
#[tokio::test]
async fn war_105_106_cloak_money_points_palette_repaint_and_free_colour() {
    let _timed = Timed::start("war_105");
    for (palette, colour, repaint) in [
        ("[1193046,1122867]", 0x12_3456, 0x11_2233),
        ("[]", 0x0a_bcde, 0x01_2345),
    ] {
        let players: [Player; 5] = [
            ("Admin", 1, 1),
            ("Chief", 1, 1),
            ("Member", 1, 1),
            ("Novice", 1, 1),
            ("Outsider", 1, 1),
        ];
        let (social, _) = launch(content(palette, SIEGE), &players, None, |db, ids| {
            clan(db, &[ids[1], ids[2]], "Falcons", 0, 2, 40);
            clan(db, &[ids[3]], "Sparrows", 0, 1, 0);
        })
        .await;
        let (mut chief, npcs) = join(&social, "Chief", 1).await;
        let (mut member, _) = join(&social, "Member", 2).await;
        let (mut novice, _) = join(&social, "Novice", 3).await;
        let (mut outsider, _) = join(&social, "Outsider", 4).await;
        let npc = npcs[&9];
        buy(&mut chief, npc, 1, 0, Code::NotAllowed).await;
        // WAR-105 (Q-2145): every listed row (3 isn't), whatever the clan's tier, grade or
        // castle, so the tier-1 novice is offered 2 (tier 2) and 4 although no clan owns the
        // castle. None outside a clan. `tint_points` only for a tier of at least
        // `cloaks.tint_min_tier` (2): the tier-2 clan at it, not the tier-1 one.
        for (bot, offered, tint) in [
            (&mut chief, &[1, 2, 4, 5, 6, 7][..], Some(4)),
            (&mut member, &[1, 2, 4, 5, 6, 7], Some(4)),
            (&mut novice, &[1, 2, 4, 5, 6, 7], None),
            (&mut outsider, &[], None),
        ] {
            bot.interact(npc).unwrap();
            let S::CloakList(list) = next(bot, |m| matches!(m, S::CloakList(_))).await else {
                unreachable!()
            };
            let ids: Vec<_> = list.cloaks.iter().map(|row| row.cloak).collect();
            assert_eq!(ids, offered);
            assert_eq!(list.tint_points, tint);
        }
        buy(&mut outsider, npc, 1, 0, Code::NotMember).await;
        buy(&mut member, npc, 1, 0, Code::NotLeader).await;
        buy(&mut novice, npc, 2, 0, Code::Level).await;
        buy(&mut novice, npc, 1, colour, Code::Level).await;
        buy(&mut chief, npc, 3, 0, Code::NotAllowed).await;
        buy(&mut chief, npc, 4, 0, Code::NotAllowed).await;
        buy(&mut chief, npc, 5, 0, Code::NotEnoughPoints).await;
        buy(&mut chief, npc, 6, 0, Code::NotEnoughMoney).await;
        buy(&mut chief, npc, 7, colour, Code::Invalid).await;
        if palette != "[]" {
            buy(&mut chief, npc, 1, 0x44_5566, Code::NotAllowed).await;
        }
        buy(&mut chief, npc, 1, 0, Code::Ok).await;
        assert_eq!(money(&social, 1).await, 75);
        buy(&mut chief, npc, 2, colour, Code::Ok).await;
        buy(&mut chief, npc, 2, repaint, Code::Ok).await;
        assert_eq!(money(&social, 1).await, 75);
        let stored = social.stored_clan("Falcons").await.unwrap();
        // 12 points and 4 for the colour, then 4 for the repaint, of 40.
        assert_eq!(
            (stored.cloak, stored.cloak_colour, stored.points),
            (2, repaint, 20)
        );
        if palette == "[]" {
            // The highest 0x00RRGGBB colour (32-messages CloakBuy) is a colour like any other.
            buy(&mut chief, npc, 2, 0x00ff_ffff, Code::Ok).await;
            let stored = social.stored_clan("Falcons").await.unwrap();
            assert_eq!((stored.cloak_colour, stored.points), (0x00ff_ffff, 16));
        }
        drop((chief, member, novice, outsider));
        social.world.end().await;
    }
}

/// WAR-106: `CloakBuy` pays the money when the chief holds at least the price: a chief holding
/// exactly the price (25) buys and is left with none; one holding one less gets
/// `not_enough_money` and keeps it.
#[tokio::test]
async fn war_106_a_cloak_price_held_exactly_is_paid_and_one_short_is_refused() {
    let _timed = Timed::start("war_106_cloak_price_edges");
    let players: [Player; 3] = [("Admin", 1, 1), ("Chief", 1, 1), ("Other", 1, 1)];
    let (social, _) = launch(content("[]", SIEGE), &players, None, |db, ids| {
        clan(db, &[ids[1]], "Falcons", 0, 2, 40);
        clan(db, &[ids[2]], "Sparrows", 0, 2, 40);
        set_money(db, ids[1], 25);
        set_money(db, ids[2], 24);
    })
    .await;
    let (mut chief, npcs) = join(&social, "Chief", 1).await;
    let (mut other, _) = join(&social, "Other", 2).await;
    let npc = npcs[&9];
    for bot in [&mut chief, &mut other] {
        bot.interact(npc).unwrap();
        next(bot, |m| matches!(m, S::CloakList(_))).await;
    }
    buy(&mut other, npc, 1, 0, Code::NotEnoughMoney).await;
    buy(&mut chief, npc, 1, 0, Code::Ok).await;
    assert_eq!((money(&social, 1).await, money(&social, 2).await), (0, 24));
    assert_eq!(social.stored_clan("Falcons").await.unwrap().cloak, 1);
    assert_eq!(social.stored_clan("Sparrows").await.unwrap().cloak, 0);
    drop((chief, other));
    social.world.end().await;
}

/// CSS-063, WAR-106: a cloak bought with clan points tells the online members `ClanEvent {
/// points_used, value }` with the points spent; one paid with money alone spends no points and
/// sends none.
#[tokio::test]
async fn css_063_cloak_points_spent_reach_the_members() {
    let _timed = Timed::start("css_063_cloak_points");
    let players: [Player; 3] = [("Admin", 1, 1), ("Chief", 1, 1), ("Member", 1, 1)];
    let (social, _) = launch(content("[]", SIEGE), &players, None, |db, ids| {
        clan(db, &[ids[1], ids[2]], "Falcons", 0, 2, 40);
    })
    .await;
    let (mut chief, npcs) = join(&social, "Chief", 1).await;
    let (mut member, _) = join(&social, "Member", 2).await;
    let npc = npcs[&9];
    chief.interact(npc).unwrap();
    next(&mut chief, |m| matches!(m, S::CloakList(_))).await;
    // Money only, then 12 points and 4 for the colour.
    buy(&mut chief, npc, 1, 0, Code::Ok).await;
    buy(&mut chief, npc, 2, 0x0a_bcde, Code::Ok).await;
    let S::ClanEvent(spent) = next(
        &mut member,
        |m| matches!(m, S::ClanEvent(event) if event.kind == p::ClanEventKind::PointsUsed),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(spent.value, Some(16));
    drop((chief, member));
    social.world.end().await;
}

/// WAR-106 (Q-2524): a `CloakList` carries every listed design up to 1,024, by id: all 498 of a
/// table with 498, the first 1,024 of one with 1,100.
#[tokio::test]
async fn war_106_q2524_the_cloak_list_carries_up_to_1024_designs() {
    let _timed = Timed::start("war_106_q2524");
    for (rows, listed) in [(498u16, 498u16), (1_100, 1_024)] {
        let mut cloaks = String::new();
        let mut prices = String::from("cloak,price,clan_points,min_tier,max_grade,owner_only,listed\n");
        for id in 1..=rows {
            cloaks.push_str(&format!("[[row]]\nid={id}\nplug_model={id}\n"));
            prices.push_str(&format!("{id},1,0,1,0,false,true\n"));
        }
        let content = content("[]", SIEGE)
            .file("tables/clan_cloaks.toml", &cloaks)
            .file("tables/clan_cloak_prices.csv", &prices);
        let players: [Player; 2] = [("Admin", 1, 1), ("Chief", 1, 1)];
        let (social, _) = launch(content, &players, None, |db, ids| {
            clan(db, &[ids[1]], "Falcons", 0, 2, 40);
        })
        .await;
        let (mut chief, npcs) = join(&social, "Chief", 1).await;
        chief.interact(npcs[&9]).unwrap();
        let S::CloakList(list) = next(&mut chief, |m| matches!(m, S::CloakList(_))).await else {
            unreachable!()
        };
        let ids: Vec<u16> = list.cloaks.iter().map(|row| row.cloak).collect();
        assert_eq!(ids, (1..=listed).collect::<Vec<_>>(), "{rows} rows");
        drop(chief);
        social.world.end().await;
    }
}

/// WAR-106 (engine#216): a cloak whose price (1,000) only money edited in memory covers (a GM
/// `money` to 1,600, saved 100) is bought at once: the castle write takes the price from the live
/// money and 600 is saved.
#[tokio::test]
async fn war_106_a_cloak_price_covered_by_unsaved_money_is_paid() {
    let _timed = Timed::start("war_106_unsaved_money");
    let players: [Player; 2] = [("Admin", 1, 1), ("Chief", 1, 1)];
    let (social, _) = launch(content("[]", SIEGE), &players, None, |db, ids| {
        clan(db, &[ids[1]], "Falcons", 0, 2, 40);
    })
    .await;
    let (mut gm, _) = join(&social, "Admin", 0).await;
    let (mut chief, npcs) = join(&social, "Chief", 1).await;
    let npc = npcs[&9];
    assert!(gm_reply(&mut gm, "money +1500 Chief").await.ok);
    assert_eq!(money(&social, 1).await, 100, "the edit is not saved yet");
    chief.interact(npc).unwrap();
    next(&mut chief, |m| matches!(m, S::CloakList(_))).await;
    buy(&mut chief, npc, 6, 0, Code::Ok).await;
    assert_eq!(money(&social, 1).await, 600);
    assert_eq!(social.stored_clan("Falcons").await.unwrap().cloak, 6);
    drop((gm, chief));
    social.world.end().await;
}

/// WAR-106 (engine#216): an unsaved NPC sale (the item gone and 300 more money in memory only),
/// then a cloak bought at once for 25: storage as a stop would load it has the item gone and 375.
#[tokio::test]
async fn war_106_a_cloak_payment_keeps_an_unsaved_sale() {
    let _timed = Timed::start("war_106_unsaved_sale");
    let players: [Player; 2] = [("Admin", 1, 1), ("Chief", 1, 1)];
    let (social, _) = launch(selling(content("[]", SIEGE)), &players, None, |db, ids| {
        clan(db, &[ids[1]], "Falcons", 0, 2, 40);
        fill_bag_saved(db, ids[1]);
    })
    .await;
    let (mut chief, npcs) = join(&social, "Chief", 1).await;
    let id = social.ids[1];
    assert_eq!(sell(&social, &mut chief, npcs[&12], id).await, 100);
    chief.interact(npcs[&9]).unwrap();
    next(&mut chief, |m| matches!(m, S::CloakList(_))).await;
    buy(&mut chief, npcs[&9], 1, 0, Code::Ok).await;
    kept(&social, id, 375).await;
    drop(chief);
    social.world.end().await;
}

/// WAR-101 (engine#216): an unsaved NPC sale, then a siege application at once, paying the fee
/// of 30: storage as a stop would load it has the item gone and 370.
#[tokio::test]
async fn war_101_a_siege_fee_keeps_an_unsaved_sale() {
    let _timed = Timed::start("war_101_unsaved_sale");
    let players: [Player; 3] = [("Admin", 1, 1), ("Owner", 1, 1), ("Chief", 1, 1)];
    let (social, clock) = launch(selling(content("[]", SIEGE)), &players, Some(-1), |db, ids| {
        clan(db, &[ids[1]], "Bastion", 0, 1, 0);
        clan(db, &[ids[2]], "Falcons", 1, 1, 0);
        fill_bag_saved(db, ids[2]);
    })
    .await;
    let clock = clock.unwrap();
    let (mut gm, _) = join(&social, "Admin", 0).await;
    let (mut chief, npcs) = join(&social, "Chief", 2).await;
    assert!(gm_reply(&mut gm, "castle owner 1 Bastion").await.ok);
    clock.set(0);
    social.war_tick().await.unwrap();
    let id = social.ids[2];
    assert_eq!(sell(&social, &mut chief, npcs[&12], id).await, 100);
    open(&mut chief, npcs[&7], p::SiegeWindow::Guard).await;
    let applied = ask(&mut chief, request(npcs[&7], Op::Apply), Code::Ok).await;
    assert_eq!(applied.fee, Some(30));
    kept(&social, id, 370).await;
    drop((gm, chief));
    social.world.end().await;
}

/// WAR-103 (engine#216): an unsaved NPC sale, then a walk into the keep paying the entry fee of
/// 20: storage as a stop would load it has the item gone, 380, and the keep.
#[tokio::test]
async fn war_103_an_entry_fee_keeps_an_unsaved_sale() {
    let _timed = Timed::start("war_103_unsaved_sale");
    let players: [Player; 1] = [("Admin", 1, 1)];
    let (social, _) = launch(selling(gated(content("[]", SIEGE))), &players, None, |db, ids| {
        store_fee(db, 20);
        fill_bag_saved(db, ids[0]);
    })
    .await;
    let (mut gm, entity, zone) = join_entry(&social, "Admin", 0).await;
    let shop = zone
        .entities
        .iter()
        .find(|spawn| spawn.template == 12)
        .map(|spawn| spawn.id)
        .unwrap();
    let id = social.ids[0];
    assert_eq!(sell(&social, &mut gm, shop, id).await, 100);
    step_to(&social, &mut gm, entity, 1, 4.4).await;
    let arrived = arrival(&mut gm).await;
    assert!(matches!(arrived, Ok(2)), "{arrived:?}");
    kept(&social, id, 380).await;
    assert_eq!(social.saved(id).await.zone, 2);
    drop(gm);
    social.world.end().await;
}

/// WAR-104, WAR-106: registration beyond 64 applicants is `full` with no charge; `apply` while
/// the castle's war is open is `not_open` and `assault` `busy`; with `castle.assault` and the
/// rule `siege_assault` agreeing, `assault` opens the war at once with the asking clan as the only
/// challenger. An `owner_only` cloak is listed and sold to the owner's chief, and with
/// `castle.strip_cloak` a clan that loses the castle loses it.
#[tokio::test]
async fn war_104_105_106_full_registration_assault_and_owner_only_cloak() {
    let _timed = Timed::start("war_104_assault");
    let (war, _) = SIEGE.split_once("[[castle.definitions]]").unwrap();
    let siege = format!(
        r#"{war}
[castle]
assault=true
strip_cloak=true
[[castle.definitions]]
id=1
name="castle.keep"
war=7
towns=[[1],[2]]
fee=30
challengers=1
"#
    );
    let players: [Player; 3] = [("Admin", 1, 1), ("Chief", 1, 1), ("Rival", 1, 1)];
    let (social, _) = launch(content("[]", &siege), &players, Some(0), |db, ids| {
        clan(db, &[ids[1]], "Falcons", 0, 1, 0);
        clan(db, &[ids[2]], "Hawks", 0, 1, 0);
        // Applications from clans that disbanded while registration was open.
        db.commit_castle(&CastleCommit {
            world: WORLD,
            castles: vec![Castle {
                id: 1,
                rates: vec![0, 0],
                cutoff: Some(60),
                applicants: (100..164)
                    .map(|clan| SiegeApplicant {
                        clan,
                        payer: ids[2],
                        fee: 0,
                        chosen: false,
                    })
                    .collect(),
                ..Castle::default()
            }],
            ..CastleCommit::default()
        })
        .unwrap();
    })
    .await;
    let (mut gm, _) = join(&social, "Admin", 0).await;
    let (mut chief, npcs) = join(&social, "Chief", 1).await;
    let guard = npcs[&7];
    open(&mut chief, guard, p::SiegeWindow::Guard).await;
    ask(&mut chief, request(guard, Op::Apply), Code::Full).await;
    assert_eq!(money(&social, 1).await, 100);

    assert!(gm_reply(&mut gm, "war open 7").await.ok);
    ask(&mut chief, request(guard, Op::Apply), Code::NotOpen).await;
    ask(&mut chief, request(guard, Op::Assault), Code::Busy).await;
    assert!(gm_reply(&mut gm, "war close 7").await.ok);
    ticking(
        &social,
        &mut chief,
        |m| matches!(m, S::WarState(state) if state.war == 7 && state.state == p::WarPhase::Closed),
    )
    .await;
    ask(&mut chief, request(guard, Op::Assault), Code::Ok).await;
    let clan = social.clans().membership(social.ids[1]).unwrap().clan;
    let stored = social.storage().stored_wars(WORLD).unwrap().await.unwrap();
    assert_eq!(stored.instances[0].progress.siege_challengers, [clan]);

    assert!(gm_reply(&mut gm, "castle owner 1 Falcons").await.ok);
    chief.interact(npcs[&9]).unwrap();
    next(
        &mut chief,
        |m| matches!(m, S::CloakList(list) if list.cloaks.iter().any(|row| row.cloak == 4)),
    )
    .await;
    buy(&mut chief, npcs[&9], 4, 0, Code::Ok).await;
    assert_eq!(social.stored_clan("Falcons").await.unwrap().cloak, 4);
    assert!(gm_reply(&mut gm, "castle owner 1 Hawks").await.ok);
    assert_eq!(social.stored_clan("Falcons").await.unwrap().cloak, 0);
    assert!(gm_reply(&mut gm, "war close 7").await.ok);
    drop((gm, chief));
    social.world.end().await;
}

/// A warp area of zone 1 into the keep beside the players' place: a walk from (4, 0, 4) to
/// (4.4, 0, 4) enters it, the character's own entry (ZON-103), which pays the entry fee.
const GATE: &str = r#"
[[warp]]
id=2
trigger={rects=[[4.25,3.75,4.75,4.25]]}
to_zone=2
to_position=[24,0.875,24]
"#;

/// `content` with [`GATE`] in zone 1.
fn gated(content: Content) -> Content {
    content.zone(&format!("{SERVICES}{GATE}"))
}

/// Sends one walk report of `bot` to `x` on z = 4, waits until the zone holds it and runs the
/// zone tick that applies it; what arrived before the tick.
async fn step_to(social: &Social, bot: &mut Bot, entity: EntityId, seq: u16, x: f32) -> Vec<S> {
    bot.move_input(p::MoveInput {
        seq,
        tick: u32::MAX,
        position: [x, 0.0, 4.0],
        heading: 0.0,
        mode: p::MoveMode::Walk,
        speed: None,
    })
    .unwrap();
    let seen = zone_barrier(bot, entity).await;
    social.tick_zone(WORLD, 1, 1).await.unwrap();
    seen
}

/// As [`step_to`], for a walk that stays in the zone: with what the tick sent, up to a zone
/// round trip after it. A walk out of the gate and back into it.
async fn walk(social: &Social, bot: &mut Bot, entity: EntityId, seq: u16, x: f32) -> Vec<S> {
    let mut seen = step_to(social, bot, entity, seq, x).await;
    seen.extend(zone_barrier(bot, entity).await);
    assert!(
        !seen.iter().any(|m| matches!(m, S::MoveCorrection(_))),
        "the walk to {x} was corrected: {seen:?}"
    );
    seen
}

fn told_not_enough_money(seen: &[S]) -> bool {
    seen.iter()
        .any(|m| matches!(m, S::SystemMessage(message) if message.text == "war.entry.not_enough_money"))
}

/// One stored castle 1 with entry fee `fee` and no collected tax.
fn store_fee(db: &SqliteStorage, fee: u64) {
    db.commit_castle(&CastleCommit {
        world: WORLD,
        castles: vec![Castle {
            id: 1,
            rates: vec![0, 0],
            fee,
            ..Castle::default()
        }],
        ..CastleCommit::default()
    })
    .unwrap();
}

/// WAR-103 (Q-2398, Q-2410): a warp into a fee zone, a walked-into area's included, pays the fee,
/// and without it is refused `not_enough_money`; a GM's move pays none and is never refused for
/// it. An administrator with 10 money (stored fee 20) walks into the gate to the keep, is told
/// `not_enough_money` and keeps its money and zone. `zone 2` then takes it to the keep with its 10
/// money. (The capture replay's arrival, refused here before Q-2410, is free:
/// [`war_103_q2410_a_town_return_skill_landing_script_placement_and_replay_arrival_pay_no_fee`].)
#[tokio::test]
async fn war_103_q2398_an_own_entry_without_the_fee_is_refused_and_a_gm_move_pays_none() {
    let _timed = Timed::start("war_103_fee_refusal");
    let players: [Player; 1] = [("Admin", 1, 1)];
    let (social, _) = launch(gated(content("[]", SIEGE)), &players, None, |db, ids| {
        set_money(db, ids[0], 10);
        store_fee(db, 20);
    })
    .await;
    let (mut gm, entity, _) = join_entry(&social, "Admin", 0).await;
    // Run the zone's clock on so that a walk from the arrival is within the speed limit.
    social.tick_zone(WORLD, 1, 20).await.unwrap();
    let seen = walk(&social, &mut gm, entity, 1, 4.4).await;
    assert!(told_not_enough_money(&seen), "{seen:?}");
    assert!(!seen.iter().any(|m| matches!(m, S::ZoneChange(_))), "{seen:?}");
    let saved = social.saved(social.ids[0]).await;
    assert_eq!((saved.money, saved.zone), (10, 1));

    gm.gm_command("zone 2").unwrap();
    let mut seen = Vec::new();
    let change = timeout(WATCHDOG, async {
        loop {
            match gm.recv().await.unwrap() {
                S::ZoneChange(change) => return change,
                other => seen.push(other),
            }
        }
    })
    .await
    .expect("no ZoneChange");
    assert_eq!(change.zone, 2);
    assert!(!told_not_enough_money(&seen), "{seen:?}");
    gm.zone_ready(2).await.unwrap();
    drop(gm);
    let saved = social.saved(social.ids[0]).await;
    assert_eq!((saved.money, saved.zone), (10, 2));
}

/// The castle content with a familiar and two statuses: familiar kind 1 (template 13) whose item
/// 600 is worn in place 1 (`familiars.slot`), summoned by skill 1; status 1 goes with the character
/// on a zone change and status 3 ends at one (`ends_on` `zone_change`).
fn keeper_content() -> Content {
    keeper_with(SIEGE)
}

/// [`keeper_content`] with `war` as the war part in place of [`SIEGE`].
fn keeper_with(war: &str) -> Content {
    content("[]", war)
        .part("companions", "[familiars]\nslot=1")
        .file(
            "tables/companion_kinds.toml",
            "[[row]]\nid=1\nkey='hare'\nrole='familiar'\ntemplate=13\nitem=600\nlevel_max=40",
        )
        .file(
            "tables/items.toml",
            &format!(
                "{ITEMS}\n[[row]]\nid=600\nname='item.hare'\nslots=[1]\nfamiliar='familiar'\nfamiliar_kind=1"
            ),
        )
        .file(
            "tables/skills.toml",
            "[[row]]\nid=1\nname='skill.call_hare'\naim='self'\naffects='self'",
        )
        .file(
            "tables/skill_effects.toml",
            "[[row]]\nskill=1\norder=0\nkind='familiar'\nfamiliar_action='summon'",
        )
        .file(
            "tables/statuses.toml",
            "[[row]]\nid=1\nkey='survives'\npersist='online'\nends_on=[]\n\
             [[row]]\nid=3\nkey='on_zone'\npersist='online'\nends_on=['zone_change']",
        )
}

/// The keeper's familiar: serial [`HARE`], worn in place 1.
const HARE: u64 = 700;

/// [`keeper_content`] with the duel rules `duel` (a `[duel]` table) beside [`SIEGE`], and no
/// regeneration.
pub(super) fn duel_keeper_content(duel: &str) -> Content {
    let rules = RULES.replacen(
        "return {",
        "return {\n    regen=function() return {hp=0, mp=0} end,",
        1,
    );
    keeper_with(&format!("{SIEGE}\n{duel}")).rules(&rules)
}

/// Character `id` with `money`, its familiar [`HARE`] worn and recorded, and statuses 1 and 3 for
/// 600 s ([`keeper_content`]).
pub(super) fn keeper_state(db: &SqliteStorage, id: CharId, money: u64) {
    use cs_storage::{FamiliarRecord, FamiliarWrite, StatusInstance, StatusTime};

    let mut state = db.load_character(id).unwrap().unwrap().state;
    state.money = money;
    state.inventory = vec![instance(0, 1, HARE, 600, 1)].into();
    state.skill_timers.statuses = [1, 3]
        .map(|status| StatusInstance {
            status,
            skill: None,
            item: None,
            beneficial: true,
            time: StatusTime::RemainingMillis(600_000),
            mods: Vec::new(),
            form: None,
            source_name: None,
            extended: false,
        })
        .to_vec();
    db.save_character_state(id, &state).unwrap();
    db.write_familiar(&FamiliarWrite {
        record: FamiliarRecord {
            serial: HARE,
            kind: 1,
            name: "Falcon".to_owned(),
            name_key: "falcon".to_owned(),
            level: 1,
            experience: 0,
            satiety: 10_000,
            hp: 100,
            mp: 20,
            stance: None,
            holder: Some(id),
            created_at: 0,
            died_at: None,
            summon_at_login: false,
            has_contents: false,
        },
        unique_name: true,
        places: None,
    })
    .unwrap();
}

/// Summons the keeper's familiar with skill 1; its `CompanionInfo`.
pub(super) async fn summon_hare(bot: &mut Bot) -> p::CompanionInfo {
    bot.skill_cast(p::SkillCast {
        seq: 1,
        skill: 1,
        target: None,
        point: None,
        power: None,
        status: None,
        familiar: None,
    })
    .unwrap();
    let S::CompanionInfo(familiar) = next(bot, |m| {
        assert!(!matches!(m, S::SkillFailed(_)), "the summon was refused: {m:?}");
        matches!(m, S::CompanionInfo(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(familiar.serial, Some(HARE));
    familiar
}

/// WAR-103 (Q-2394): a zone change refused for any reason, the entry fee included, changes nothing
/// of the character; what leaving a zone ends is ended only once every check has passed. An
/// administrator with 10 money (stored fee 20) has its familiar summoned, statuses 1 and 3, a
/// trade ask from Walker waiting and the shop window open: walking into the gate to the keep (an
/// entry that pays the fee, Q-2398) is refused `not_enough_money` with no `CompanionGone`,
/// `StatusUpdate`, `NpcWindowClose` or `TradeState`; the shop window is still open (accepting the
/// trade closes it `trading`). With the trade open a second walk in is refused the same way and the
/// trade stays. With 100 money the change is paid (80 left): status 3 ends, the familiar is
/// dismissed `zone`, the trade ends `left` for Walker, and the character arrives in the keep with
/// status 1.
#[tokio::test]
async fn war_103_q2394_a_refused_zone_change_keeps_the_familiar_statuses_trade_and_window() {
    let _timed = Timed::start("war_103_q2394");
    let players: [Player; 2] = [("Admin", 1, 1), ("Walker", 1, 1)];
    let (social, _) = launch(gated(keeper_content()), &players, None, |db, ids| {
        keeper_state(db, ids[0], 10);
        store_fee(db, 20);
    })
    .await;
    let (mut gm, entity, entry) = join_entry(&social, "Admin", 0).await;
    let instances: BTreeMap<u16, u32> = entry
        .statuses
        .expect("the stored statuses")
        .set
        .iter()
        .map(|status| (status.status, status.instance))
        .collect();
    assert_eq!(instances.keys().copied().collect::<Vec<_>>(), [1, 3]);
    let shop = entry
        .entities
        .iter()
        .find(|spawn| spawn.template == 12)
        .expect("the shop NPC")
        .id;
    let (mut walker, walker_entity, _) = join_entry(&social, "Walker", 1).await;
    // Run the zone's clock on so that a walk from the arrival is within the speed limit.
    social.tick_zone(WORLD, 1, 20).await.unwrap();

    let familiar = summon_hare(&mut gm).await;
    walker.ask_trade(entity).unwrap();
    next(&mut gm, |m| matches!(m, S::TradeAsked(_))).await;
    gm.interact(shop).unwrap();
    next(&mut gm, |m| matches!(m, S::ShopOpen(open) if open.npc == shop)).await;

    let kept = |seen: &[S], step: &str| {
        assert!(told_not_enough_money(seen), "{step}: {seen:?}");
        assert!(
            !seen.iter().any(|m| matches!(
                m,
                S::CompanionGone(_)
                    | S::StatusUpdate(_)
                    | S::NpcWindowClose(_)
                    | S::TradeState(_)
                    | S::ZoneChange(_)
            )),
            "{step}: {seen:?}"
        );
    };
    let seen = walk(&social, &mut gm, entity, 1, 4.4).await;
    kept(&seen, "window and ask");
    gm.answer_trade(true).unwrap();
    let S::NpcWindowClose(close) = next(&mut gm, |m| matches!(m, S::NpcWindowClose(_))).await else {
        unreachable!()
    };
    assert_eq!(
        (close.npc, close.window, close.code),
        (shop, p::NpcWindow::Shop, Some(p::ItemCode::Trading))
    );
    next(
        &mut walker,
        |m| matches!(m, S::TradeState(state) if state.state == p::TradePhase::Open),
    )
    .await;
    next(
        &mut gm,
        |m| matches!(m, S::TradeState(state) if state.state == p::TradePhase::Open),
    )
    .await;

    walk(&social, &mut gm, entity, 2, 4.0).await;
    let seen = walk(&social, &mut gm, entity, 3, 4.4).await;
    kept(&seen, "trade");
    let seen = zone_barrier(&mut walker, walker_entity).await;
    assert!(!seen.iter().any(|m| matches!(m, S::TradeState(_))), "{seen:?}");
    let saved = social.saved(social.ids[0]).await;
    assert_eq!((saved.money, saved.zone), (10, 1));

    assert!(gm_reply(&mut gm, "money 100 Admin").await.ok);
    walk(&social, &mut gm, entity, 4, 4.0).await;
    step_to(&social, &mut gm, entity, 5, 4.4).await;
    let (mut removed, mut gone) = (Vec::new(), None);
    let change = timeout(WATCHDOG, async {
        loop {
            match gm.recv().await.unwrap() {
                S::StatusUpdate(update) => removed.extend(update.removed),
                S::CompanionGone(companion) => gone = Some((companion.id, companion.reason)),
                S::ZoneChange(change) => return change,
                _ => {}
            }
        }
    })
    .await
    .expect("no ZoneChange");
    assert_eq!(change.zone, 2);
    assert_eq!(removed, [instances[&3]]);
    assert_eq!(gone, Some((familiar.id, p::CompanionGoneReason::Zone)));
    let S::TradeState(ended) = next(
        &mut walker,
        |m| matches!(m, S::TradeState(state) if state.state == p::TradePhase::None),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(ended.reason, Some(p::TradeReason::Left));
    let arrived = gm.zone_ready(2).await.unwrap();
    assert_eq!(
        arrived
            .statuses
            .expect("the statuses that went along")
            .set
            .iter()
            .map(|status| status.instance)
            .collect::<Vec<_>>(),
        [instances[&1]]
    );
    drop((gm, walker));
    let saved = social.saved(social.ids[0]).await;
    assert_eq!((saved.money, saved.zone), (80, 2));
}

/// Runs `sql` (triggers) on the database file `db` beside the server.
pub(super) fn execute(db: &std::path::Path, sql: &str) {
    rusqlite::Connection::open(db)
        .unwrap()
        .execute_batch(sql)
        .unwrap();
}

/// Writes of the keeper's familiar record fail.
pub(super) const REFUSE_HARE: &str =
    "CREATE TRIGGER refuse_hare_update BEFORE UPDATE ON familiars WHEN OLD.serial = 700
     BEGIN SELECT RAISE(ABORT, 'test write failure'); END;
     CREATE TRIGGER refuse_hare_insert BEFORE INSERT ON familiars WHEN NEW.serial = 700
     BEGIN SELECT RAISE(ABORT, 'test write failure'); END;";
/// As [`REFUSE_HARE`], for the familiar record's own writes only: an item write that moves the
/// familiar's item (which sets the record's `holder`) still succeeds. [`ALLOW_HARE`] ends it.
const REFUSE_HARE_RECORD: &str =
    "CREATE TRIGGER refuse_hare_update BEFORE UPDATE OF satiety, hp, mp, summon_at_login
     ON familiars WHEN OLD.serial = 700
     BEGIN SELECT RAISE(ABORT, 'test write failure'); END;
     CREATE TRIGGER refuse_hare_insert BEFORE INSERT ON familiars WHEN NEW.serial = 700
     BEGIN SELECT RAISE(ABORT, 'test write failure'); END;";
pub(super) const ALLOW_HARE: &str = "DROP TRIGGER refuse_hare_update; DROP TRIGGER refuse_hare_insert;";
/// The castle's writes (the entry fee's payment) fail.
const REFUSE_CASTLE: &str = "CREATE TRIGGER refuse_castle_update BEFORE UPDATE ON castles
     BEGIN SELECT RAISE(ABORT, 'test write failure'); END;
     CREATE TRIGGER refuse_castle_insert BEFORE INSERT ON castles
     BEGIN SELECT RAISE(ABORT, 'test write failure'); END;";
const ALLOW_CASTLE: &str = "DROP TRIGGER refuse_castle_update; DROP TRIGGER refuse_castle_insert;";

/// WAR-103 (Q-2398): the fee is paid last, once the familiar's dismissal is recorded, so a change
/// that fails costs nothing. An administrator with 100 money (stored fee 20) and its familiar
/// summoned walks into the gate to the keep while its familiar's record cannot be written: the
/// change is refused with no `CompanionGone`, `StatusUpdate` or `ZoneChange`, and the character
/// stays in zone 1 with its 100 money. With the record writable but the fee's payment failing,
/// a second walk in is refused the same way and the familiar is kept: its dismissal had not been
/// sent. With both writable the third walk in pays (80 left) and dismisses the familiar `zone`.
#[tokio::test]
async fn war_103_q2398_a_failed_familiar_record_or_payment_costs_nothing_and_keeps_the_familiar() {
    let _timed = Timed::start("war_103_q2398_fee_last");
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("cs.db");
    let players: [Player; 1] = [("Admin", 1, 1)];
    let social = Social::launch_on_file(
        gated(keeper_content()),
        &players,
        |db, ids| {
            let admin = db.load_character(ids[0]).unwrap().unwrap();
            db.set_gm_level(admin.account_id.unwrap(), GmLevel::Administrator)
                .unwrap();
            keeper_state(db, ids[0], 100);
            store_fee(db, 20);
        },
        |config| config.limits.rate_war_burst = 64,
        &db,
    )
    .await;
    let (mut gm, entity, _) = join_entry(&social, "Admin", 0).await;
    social.tick_zone(WORLD, 1, 20).await.unwrap();
    let familiar = summon_hare(&mut gm).await;

    let nothing_ended = |seen: &[S], step: &str| {
        assert!(
            !seen
                .iter()
                .any(|m| matches!(m, S::CompanionGone(_) | S::StatusUpdate(_) | S::ZoneChange(_))),
            "{step}: {seen:?}"
        );
    };
    execute(&db, REFUSE_HARE);
    let seen = walk(&social, &mut gm, entity, 1, 4.4).await;
    nothing_ended(&seen, "familiar record");
    let saved = social.saved(social.ids[0]).await;
    assert_eq!((saved.money, saved.zone), (100, 1));

    execute(&db, &format!("{ALLOW_HARE}{REFUSE_CASTLE}"));
    walk(&social, &mut gm, entity, 2, 4.0).await;
    let seen = walk(&social, &mut gm, entity, 3, 4.4).await;
    nothing_ended(&seen, "payment");
    let saved = social.saved(social.ids[0]).await;
    assert_eq!((saved.money, saved.zone), (100, 1));

    execute(&db, ALLOW_CASTLE);
    walk(&social, &mut gm, entity, 4, 4.0).await;
    step_to(&social, &mut gm, entity, 5, 4.4).await;
    let mut gone = None;
    let change = timeout(WATCHDOG, async {
        loop {
            match gm.recv().await.unwrap() {
                S::CompanionGone(companion) => gone = Some((companion.id, companion.reason)),
                S::ZoneChange(change) => return change,
                _ => {}
            }
        }
    })
    .await
    .expect("no ZoneChange");
    assert_eq!(change.zone, 2);
    assert_eq!(gone, Some((familiar.id, p::CompanionGoneReason::Zone)));
    gm.zone_ready(2).await.unwrap();
    drop(gm);
    let saved = social.saved(social.ids[0]).await;
    assert_eq!((saved.money, saved.zone), (80, 2));
}

/// War 9, on the keep (zone 2) beside the siege, sends zone 1's players home when it opens;
/// nation 1's home is in the keep, a fee zone.
const CLEARING: &str = r#"
[[war]]
id=9
name="war.clearing"
zones=[2]
clear_on_open=[1]
"#;

/// WAR-103 (Q-2398): a character moved by the war rules and a GM's move pay no fee and are never
/// refused for it. With 10 money each (stored fee 20), an administrator's `zone 2` takes it to the
/// keep, and opening war 9 sends Walker home to the keep; both arrive with their 10 money.
#[tokio::test]
async fn war_103_q2398_a_war_send_home_and_a_gm_move_into_a_fee_zone_pay_nothing() {
    let _timed = Timed::start("war_103_q2398_free_moves");
    let players: [Player; 2] = [("Admin", 1, 1), ("Walker", 1, 1)];
    let content = content("[]", &format!("{SIEGE}{CLEARING}")).file(
        "tables/nation_homes.toml",
        "[[row]]\nid=1\nnation=1\nzone=2\narea=[24.0,24.0,24.0,24.0]\nheading=0.0\n",
    );
    let (social, _) = launch(content, &players, None, |db, ids| {
        set_money(db, ids[0], 10);
        set_money(db, ids[1], 10);
        store_fee(db, 20);
    })
    .await;
    let (mut gm, _, _) = join_entry(&social, "Admin", 0).await;
    let (mut walker, _, _) = join_entry(&social, "Walker", 1).await;
    gm.gm_command("zone 2").unwrap();
    let S::ZoneChange(change) = next(&mut gm, |m| matches!(m, S::ZoneChange(_))).await else {
        unreachable!()
    };
    assert_eq!(change.zone, 2);
    gm.zone_ready(2).await.unwrap();
    let result = gm_reply(&mut gm, "war open 9").await;
    assert!(result.ok, "{result:?}");
    let S::ZoneChange(change) = next(&mut walker, |m| matches!(m, S::ZoneChange(_))).await else {
        unreachable!()
    };
    assert_eq!(change.zone, 2);
    walker.zone_ready(2).await.unwrap();
    drop((gm, walker));
    for id in &social.ids {
        let saved = social.saved(*id).await;
        assert_eq!((saved.money, saved.zone), (10, 2));
    }
}

/// A round trip through the zone for a dead character, whose own `TargetHpRequest` is dropped
/// (WLD-032): a stall opening, which the zone answers in arrival order; what came before it.
async fn dead_barrier(bot: &mut Bot, seq: u16) -> Vec<S> {
    bot.stall_open(p::StallOpen { seq }).unwrap();
    let mut seen = until(bot, |m| matches!(m, S::ItemResult(result) if result.seq == seq)).await;
    seen.pop();
    seen
}

/// The SIEGE rules with a dead player in zone 1 respawning in the keep (zone 2) and a death
/// costing 7 experience.
fn respawn_rules() -> String {
    RULES.replacen(
        "return {",
        "return {\n    respawn_redirect=function(character)\n        if character.zone == 1 then return 2 end\n        \
         return character.zone\n    end,\n    death_penalty=function() return 7 end,",
        1,
    )
}

/// WAR-103 (Q-2394, Q-2398): a respawn pays no entry fee and is never refused for it, and its new
/// hp and mp and its cleared last death are set only once every check has passed. With the siege
/// open (a closed war's zone sends a respawn home, WAR-022), two administrators with no money and
/// 100 experience die in zone 1, whose respawn point is in the keep (stored fee 20; the death
/// costs 7). Faller's respawn while an item write of its is pending
/// is refused: it stays dead with its hp and mp, and is saved with its last death's 7. Riser's
/// respawn takes it to the keep with hp, paying nothing.
#[tokio::test]
async fn war_103_q2398_a_respawn_into_a_fee_zone_pays_nothing_and_a_refused_one_changes_nothing() {
    let _timed = Timed::start("war_103_q2398_respawn");
    let players: [Player; 3] = [("Admin", 1, 1), ("Faller", 1, 1), ("Riser", 1, 1)];
    let content = content("[]", SIEGE).rules(&respawn_rules());
    let (social, _) = launch(content, &players, None, |db, ids| {
        for &id in &ids[1..] {
            let mut character = db.load_character(id).unwrap().unwrap();
            db.set_gm_level(character.account_id.unwrap(), GmLevel::Administrator)
                .unwrap();
            character.state.money = 0;
            character.state.experience = 100;
            db.save_character_state(id, &character.state).unwrap();
        }
        store_fee(db, 20);
    })
    .await;
    let (mut admin, _) = join(&social, "Admin", 0).await;
    assert!(gm_reply(&mut admin, "war open 7").await.ok);
    let vitals = |reply| match reply {
        CombatTestReply::PlayerVitals { hp, mp, .. } => (hp, mp),
        other => panic!("{other:?}"),
    };

    let (mut faller, faller_entity, _) = join_entry(&social, "Faller", 1).await;
    social.zone(CombatTestCommand::Kill(faller_entity)).await;
    next(&mut faller, |m| matches!(m, S::Death(_))).await;
    let dead = vitals(social.zone(CombatTestCommand::PlayerVitals(faller_entity)).await);
    assert_eq!(dead.0, 0);
    social
        .zone(CombatTestCommand::ItemTransferPending {
            entity: faller_entity,
            pending: true,
        })
        .await;
    faller.respawn_request().unwrap();
    let seen = dead_barrier(&mut faller, 90).await;
    assert!(
        !seen.iter().any(|m| matches!(m, S::Respawn(_) | S::ZoneChange(_))),
        "{seen:?}"
    );
    assert_eq!(
        vitals(social.zone(CombatTestCommand::PlayerVitals(faller_entity)).await),
        dead
    );
    // The write ends (a leave waits for it), and the logout saves the character as it is.
    social
        .zone(CombatTestCommand::ItemTransferPending {
            entity: faller_entity,
            pending: false,
        })
        .await;
    faller.send(C::Logout(p::Logout {})).unwrap();
    let left = timeout(WATCHDOG, faller.leave_answer())
        .await
        .expect("no logout answer");
    assert!(
        matches!(left, Ok(cs_bot::LeaveAnswer::Disconnected(_))),
        "{left:?}"
    );
    let saved = social.saved(social.ids[1]).await;
    assert_eq!((saved.zone, saved.hp, saved.last_death_loss), (1, 0, 7));

    let (mut riser, riser_entity, _) = join_entry(&social, "Riser", 2).await;
    social.zone(CombatTestCommand::Kill(riser_entity)).await;
    next(&mut riser, |m| matches!(m, S::Death(_))).await;
    riser.respawn_request().unwrap();
    let S::ZoneChange(change) = next(&mut riser, |m| matches!(m, S::ZoneChange(_))).await else {
        unreachable!()
    };
    assert_eq!(change.zone, 2);
    riser.zone_ready(2).await.unwrap();
    drop(riser);
    let saved = social.saved(social.ids[2]).await;
    assert_eq!((saved.money, saved.zone, saved.last_death_loss), (0, 2, 0));
    assert!(saved.hp > 0, "{saved:?}");
    drop(admin);
}

/// WAR-103 with NQS-104: under `warp.price_mode = 'required'` a warp's price is needed, not
/// taken, so the entry fee is checked against all the carried money: an administrator with 22
/// money warps through the warp-list NPC's warp (price 5) into the keep (stored fee 20), arrives,
/// and keeps 2.
#[tokio::test]
async fn war_103_nqs_104_a_required_warp_price_is_not_held_back_from_the_entry_fee() {
    let _timed = Timed::start("war_103_required_price");
    let players: [Player; 1] = [("Admin", 1, 1)];
    let content = content("[]", SIEGE)
        .part("quests_party", "")
        .file("profile/world/quests_party.toml", "[warp]\nprice_mode='required'");
    let (social, _) = launch(content, &players, None, |db, ids| {
        set_money(db, ids[0], 22);
        db.commit_castle(&CastleCommit {
            world: WORLD,
            castles: vec![Castle {
                id: 1,
                rates: vec![0, 0],
                fee: 20,
                ..Castle::default()
            }],
            ..CastleCommit::default()
        })
        .unwrap();
    })
    .await;
    let (mut gm, npcs) = join(&social, "Admin", 0).await;
    gm.interact(npcs[&11]).unwrap();
    let reply = next(&mut gm, |m| matches!(m, S::ZoneChange(_) | S::WarpResult(_))).await;
    assert!(
        matches!(&reply, S::ZoneChange(change) if change.zone == 2),
        "{reply:?}"
    );
    gm.zone_ready(2).await.unwrap();
    drop(gm);
    let saved = social.saved(social.ids[0]).await;
    assert_eq!((saved.money, saved.zone), (2, 2));
}

/// How a zone change of `bot` that the test started ended: the zone it arrived in, or what came
/// before (and with) its `not_enough_money`.
async fn arrival(bot: &mut Bot) -> Result<u16, Vec<S>> {
    let mut seen = Vec::new();
    let ended = timeout(WATCHDOG, async {
        loop {
            match bot.recv().await.unwrap() {
                S::ZoneChange(change) => return Ok(change.zone),
                other => {
                    let refused = told_not_enough_money(std::slice::from_ref(&other));
                    seen.push(other);
                    if refused {
                        return Err(());
                    }
                }
            }
        }
    })
    .await
    .expect("neither a ZoneChange nor not_enough_money");
    ended.map_err(|()| seen)
}

/// WAR-103 (Q-2410): only a warp pays the entry fee, so a return to town, a skill's landing, a
/// script's placement and a replay's arrival into a fee zone are free. An administrator with 10
/// money (stored fee 20) returns to town (`town.points` sends zone 1 to the keep), casts skill 2
/// (`warp = 'home'`; the rule `warp_home` is the keep), runs event 75 (`teleport` into the keep)
/// and is moved by the capture replay's arrival in the keep: each takes it to the keep with no
/// `not_enough_money`, and it is saved there with its 10 money; a GM's `zone 1` brings it back
/// between them. (Walked-into areas and warps from a list still pay:
/// [`war_103_q2398_an_own_entry_without_the_fee_is_refused_and_a_gm_move_pays_none`],
/// [`war_103_nqs_104_q2410_a_charged_warp_keeps_its_price_until_its_last_check`].)
#[tokio::test]
async fn war_103_q2410_a_town_return_skill_landing_script_placement_and_replay_arrival_pay_no_fee() {
    let _timed = Timed::start("war_103_q2410_free_entries");
    let players: [Player; 1] = [("Admin", 1, 1)];
    let rules = RULES.replacen(
        "return {",
        "return {\n    warp_home=function() return {zone=2, point={x=24.0, z=24.0}} end,",
        1,
    );
    let content = content("[]", SIEGE)
        .rules(&rules)
        .file(
            "tables/skills.toml",
            "[[row]]\nid=2\nname='skill.go_home'\naim='self'\naffects='self'",
        )
        .file(
            "tables/skill_effects.toml",
            "[[row]]\nskill=2\norder=0\nkind='warp'\nwarp='home'",
        )
        .file(
            "events/global.csevt",
            "format=1\n[[event]]\nid=75\ndo=[{op='teleport',zone=2,position=[24.0,0.875,24.0]}]\n",
        )
        // The parts `content` lists, and the helper's, which lives in its group folder.
        .file(
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\n\
             values = ['looks', 'war', 'social', 'npc', 'helper_world']\n",
        )
        .file(
            "profile/world/helper.toml",
            "[town]\nserver_checks=false\n[[town.points]]\nzone=1\nnation=0\nto_zone=2\n\
             area=[24,24,24,24]\nwhole_metres=true\n",
        );
    let (social, _) = launch(content, &players, None, |db, ids| {
        set_money(db, ids[0], 10);
        store_fee(db, 20);
    })
    .await;
    let (mut gm, _, _) = join_entry(&social, "Admin", 0).await;
    // (step, arrived in the keep, the saved money and zone there).
    let mut arrivals = Vec::new();
    for step in ["town", "skill", "script", "replay"] {
        let arrived = match step {
            "town" => {
                gm.town_return(p::TownReturn { seq: 1 }).unwrap();
                arrival(&mut gm).await
            }
            "skill" => {
                gm.skill_cast(p::SkillCast {
                    seq: 2,
                    skill: 2,
                    target: None,
                    point: None,
                    power: None,
                    status: None,
                    familiar: None,
                })
                .unwrap();
                arrival(&mut gm).await
            }
            "script" => {
                gm.gm_command("event 75").unwrap();
                arrival(&mut gm).await
            }
            _ => {
                let hooked = social
                    .server()
                    .arrive_character_for_test(social.ids[0], 2, None)
                    .await;
                let arrived = arrival(&mut gm).await;
                assert_eq!(hooked.is_ok(), arrived.is_ok(), "{step}");
                arrived
            }
        };
        let saved = if arrived == Ok(2) {
            if step == "town" {
                // HLS-003: `ZoneChange`, then `TownResult { ok }`.
                let S::TownResult(result) = next(&mut gm, |m| matches!(m, S::TownResult(_))).await else {
                    unreachable!()
                };
                assert_eq!(result.code, p::TownCode::Ok);
            }
            gm.zone_ready(2).await.unwrap();
            let saved = social.saved(social.ids[0]).await;
            gm.gm_command("zone 1").unwrap();
            next(
                &mut gm,
                |m| matches!(m, S::ZoneChange(change) if change.zone == 1),
            )
            .await;
            gm.zone_ready(1).await.unwrap();
            Some((saved.money, saved.zone))
        } else {
            None
        };
        arrivals.push((step, arrived.is_ok(), saved));
    }
    assert_eq!(
        arrivals,
        ["town", "skill", "script", "replay"].map(|step| (step, true, Some((10, 2))))
    );
}

/// The `fee` rows of the item log (ISV-110) in the database file `db`, in order.
fn fee_rows(db: &std::path::Path) -> Vec<i64> {
    rusqlite::Connection::open(db)
        .unwrap()
        .prepare("SELECT money FROM item_log WHERE kind = 'fee' ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// NQS-104 with WAR-103 and ISV-110 (Q-2410): a warp's own price is checked with its other checks
/// and taken last, after the familiar's dismissal record, as the entry fee is, so a refused warp
/// keeps it. An administrator with 100 money and its familiar summoned uses the warp-list NPC's
/// warp (price 5, `charged`), in three runs: to a point of zone 1 beyond the familiar's leash, to
/// zone 2 with no castle fee zone, and into the keep (stored fee 20). With the familiar's record
/// failing ([`REFUSE_HARE_RECORD`]: an item write would still succeed) the warp is answered `other` with no `InventoryUpdate`, `CompanionGone`, `Teleport` or
/// `ZoneChange`, and the character keeps its 100 money with no `fee` row; into the keep, with the
/// record written but the fee's payment failing, the same. Then the warp takes the price (and into
/// the keep the fee: 75 left, 20 collected), logs one `fee` row of 5, and dismisses the familiar
/// `zone`.
#[tokio::test]
async fn war_103_nqs_104_q2410_a_charged_warp_keeps_its_price_until_its_last_check() {
    let _timed = Timed::start("war_103_nqs_104_q2410_price");
    let no_fee_zone = SIEGE.replacen("fee_zones=[2]\n", "", 1);
    for (case, to, war, fee) in [
        ("same zone", "to_zone=1\nto_position=[44,0,44]", &*no_fee_zone, 0),
        (
            "other zone",
            "to_zone=2\nto_position=[24,0.875,24]",
            &*no_fee_zone,
            0,
        ),
        ("fee zone", "to_zone=2\nto_position=[24,0.875,24]", SIEGE, 20),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cs.db");
        let services = SERVICES.replacen("to_zone=2\nto_position=[24,0.875,24]", to, 1);
        let players: [Player; 1] = [("Admin", 1, 1)];
        let social = Social::launch_on_file(
            keeper_with(war).zone(&services),
            &players,
            |db, ids| {
                let admin = db.load_character(ids[0]).unwrap().unwrap();
                db.set_gm_level(admin.account_id.unwrap(), GmLevel::Administrator)
                    .unwrap();
                keeper_state(db, ids[0], 100);
                store_fee(db, 20);
            },
            |config| config.limits.rate_war_burst = 64,
            &db,
        )
        .await;
        let (mut gm, npcs) = join(&social, "Admin", 0).await;
        let familiar = summon_hare(&mut gm).await;
        let refused = |seen: &[S], step: &str| {
            assert!(
                matches!(seen.last(), Some(S::WarpResult(result)) if result.code != p::WarpCode::Ok),
                "{case}, {step}: {seen:?}"
            );
            assert!(
                !seen.iter().any(|m| matches!(
                    m,
                    S::InventoryUpdate(_) | S::CompanionGone(_) | S::Teleport(_) | S::ZoneChange(_)
                )),
                "{case}, {step}: {seen:?}"
            );
        };
        execute(&db, REFUSE_HARE_RECORD);
        gm.interact(npcs[&11]).unwrap();
        let seen = until(&mut gm, |m| matches!(m, S::WarpResult(_))).await;
        refused(&seen, "familiar record");
        assert_eq!(social.saved(social.ids[0]).await.money, 100, "{case}");
        assert!(fee_rows(&db).is_empty(), "{case}");
        execute(&db, ALLOW_HARE);
        if fee != 0 {
            execute(&db, REFUSE_CASTLE);
            gm.interact(npcs[&11]).unwrap();
            let seen = until(&mut gm, |m| matches!(m, S::WarpResult(_))).await;
            refused(&seen, "fee payment");
            assert_eq!(social.saved(social.ids[0]).await.money, 100, "{case}");
            assert!(fee_rows(&db).is_empty(), "{case}");
            execute(&db, ALLOW_CASTLE);
        }
        gm.interact(npcs[&11]).unwrap();
        let seen = until(&mut gm, |m| matches!(m, S::Teleport(_) | S::ZoneChange(_))).await;
        assert!(
            seen.iter().any(|m| matches!(m, S::CompanionGone(gone)
                if gone.id == familiar.id && gone.reason == p::CompanionGoneReason::Zone)),
            "{case}: {seen:?}"
        );
        let zone = if case == "same zone" { 1 } else { 2 };
        if zone == 2 {
            gm.zone_ready(2).await.unwrap();
        }
        let saved = social.saved(social.ids[0]).await;
        assert_eq!((saved.money, saved.zone), (95 - fee, zone), "{case}");
        assert_eq!(fee_rows(&db), [5], "{case}");
        let castle = social.storage().castles(WORLD).unwrap().await.unwrap();
        assert_eq!(castle[0].collected, fee, "{case}");
        drop(gm);
    }
}

/// A `war` row of the item log: the money, the payer's id and name, and what received it.
type WarRow = (i64, Option<i64>, Option<String>, Option<String>);

/// The `war` rows of the item log (ISV-110) in the database file `db`, in order.
fn war_rows(db: &std::path::Path) -> Vec<WarRow> {
    rusqlite::Connection::open(db)
        .unwrap()
        .prepare(
            "SELECT money, from_character, from_name, to_context FROM item_log
             WHERE kind = 'war' ORDER BY id",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// [`Social::launch_on_file`] at `db` with `content`: one administrator, Admin, with [`keeper_state`]
/// and `money`, and castle 1's stored entry fee 20.
async fn admin_on_file(content: Content, db: &std::path::Path, money: u64) -> Social {
    let players: [Player; 1] = [("Admin", 1, 1)];
    Social::launch_on_file(
        content,
        &players,
        |db, ids| {
            let admin = db.load_character(ids[0]).unwrap().unwrap();
            db.set_gm_level(admin.account_id.unwrap(), GmLevel::Administrator)
                .unwrap();
            keeper_state(db, ids[0], money);
            store_fee(db, 20);
        },
        |config| config.limits.rate_war_burst = 64,
        db,
    )
    .await
}

/// WAR-103 with ISV-110 (Q-2417): the paid entry fee has its own `war` row in the item log, from
/// the character to the castle, written with the payment. An administrator with 100 money (stored
/// fee 20) enters the keep twice over, in two runs: by walking into the gate, and by the warp-list
/// NPC's warp (price 5, `charged`). With the fee's payment failing the entry is refused and no
/// row is written; then the entry pays, and one `war` row of 20 from Admin to `castle:1` is
/// logged, beside the warp's `fee` row of 5.
#[tokio::test]
async fn war_103_isv_110_q2417_a_paid_entry_fee_logs_a_war_row_to_the_castle() {
    let _timed = Timed::start("war_103_q2417_fee_row");
    for case in ["walk", "warp"] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cs.db");
        let social = admin_on_file(gated(keeper_content()), &db, 100).await;
        let (mut gm, entity, zone) = join_entry(&social, "Admin", 0).await;
        social.tick_zone(WORLD, 1, 20).await.unwrap();
        let npc = zone
            .entities
            .iter()
            .find(|spawn| spawn.template == 11)
            .map(|spawn| spawn.id)
            .unwrap();
        execute(&db, REFUSE_CASTLE);
        let seen = if case == "walk" {
            walk(&social, &mut gm, entity, 1, 4.4).await
        } else {
            gm.interact(npc).unwrap();
            until(&mut gm, |m| matches!(m, S::WarpResult(_))).await
        };
        assert!(
            !seen.iter().any(|m| matches!(m, S::ZoneChange(_))),
            "{case}: {seen:?}"
        );
        assert!(war_rows(&db).is_empty(), "{case}");
        assert!(fee_rows(&db).is_empty(), "{case}");
        execute(&db, ALLOW_CASTLE);
        if case == "walk" {
            walk(&social, &mut gm, entity, 2, 4.0).await;
            step_to(&social, &mut gm, entity, 3, 4.4).await;
        } else {
            gm.interact(npc).unwrap();
        }
        let arrived = arrival(&mut gm).await;
        assert!(matches!(arrived, Ok(2)), "{case}: {arrived:?}");
        gm.zone_ready(2).await.unwrap();
        let id = social.ids[0];
        let price = if case == "walk" { 0 } else { 5 };
        assert_eq!(social.saved(id).await.money, 80 - price, "{case}");
        let payer = i64::try_from(id.0).unwrap();
        assert_eq!(
            war_rows(&db),
            [(
                20,
                Some(payer),
                Some("Admin".to_owned()),
                Some("castle:1".to_owned())
            )],
            "{case}"
        );
        let fees: &[i64] = if case == "walk" { &[] } else { &[5] };
        assert_eq!(fee_rows(&db), fees, "{case}");
        drop(gm);
    }
}

/// WAR-103 with NQS-104 (Q-2417): a warp without a price writes its new place only after its last
/// check, as a priced one does, so a refused one moves nothing. An administrator with its familiar
/// summoned uses the warp-list NPC's warp (price 0), in two runs: to a point of zone 1 beyond the
/// familiar's leash, and to zone 2 (no castle fee zone). With the familiar's record failing
/// ([`REFUSE_HARE_RECORD`]) the warp is answered `other` with no `Teleport`, `ZoneChange` or
/// `CompanionGone`; the stored place and the place `where` shows are those from before. With the
/// record writable the warp takes it there, and its new place is stored.
#[tokio::test]
async fn war_103_nqs_104_q2417_a_free_warp_refused_by_its_familiar_record_keeps_its_place() {
    let _timed = Timed::start("war_103_q2417_free_warp");
    let no_fee_zone = SIEGE.replacen("fee_zones=[2]\n", "", 1);
    for (case, to, zone, at) in [
        ("same zone", "to_zone=1\nto_position=[44,0,44]", 1, [44.0, 44.0]),
        (
            "other zone",
            "to_zone=2\nto_position=[24,0.875,24]",
            2,
            [24.0, 24.0],
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cs.db");
        let services = SERVICES.replacen("price=5\n", "price=0\n", 1).replacen(
            "to_zone=2\nto_position=[24,0.875,24]",
            to,
            1,
        );
        let social = admin_on_file(keeper_with(&no_fee_zone).zone(&services), &db, 100).await;
        let (mut gm, npcs) = join(&social, "Admin", 0).await;
        let familiar = summon_hare(&mut gm).await;
        let id = social.ids[0];
        let before = social.saved(id).await;
        let shown = gm_reply(&mut gm, "where").await.text;

        execute(&db, REFUSE_HARE_RECORD);
        gm.interact(npcs[&11]).unwrap();
        let seen = until(&mut gm, |m| matches!(m, S::WarpResult(_))).await;
        assert!(
            matches!(seen.last(), Some(S::WarpResult(result)) if result.code == p::WarpCode::Other),
            "{case}: {seen:?}"
        );
        assert!(
            !seen
                .iter()
                .any(|m| matches!(m, S::CompanionGone(_) | S::Teleport(_) | S::ZoneChange(_))),
            "{case}: {seen:?}"
        );
        let stored = social.saved(id).await;
        assert_eq!(
            (stored.zone, stored.position),
            (before.zone, before.position),
            "{case}: the stored place"
        );
        assert_eq!(
            gm_reply(&mut gm, "where").await.text,
            shown,
            "{case}: the place in memory"
        );

        execute(&db, ALLOW_HARE);
        gm.interact(npcs[&11]).unwrap();
        let seen = until(&mut gm, |m| matches!(m, S::Teleport(_) | S::ZoneChange(_))).await;
        assert!(
            seen.iter().any(|m| matches!(m, S::CompanionGone(gone)
                if gone.id == familiar.id && gone.reason == p::CompanionGoneReason::Zone)),
            "{case}: {seen:?}"
        );
        if zone == 2 {
            gm.zone_ready(2).await.unwrap();
        }
        let stored = social.saved(id).await;
        assert_eq!((stored.zone, stored.money), (zone, 100), "{case}");
        assert!(
            (stored.position[0] - at[0]).abs() < 0.01 && (stored.position[2] - at[1]).abs() < 0.01,
            "{case}: {:?}",
            stored.position
        );
        assert!(fee_rows(&db).is_empty(), "{case}");
        drop(gm);
    }
}

/// WAR-020 with WLD-102: a war's entry checks run before the rule `warp_allowed`: with a rule
/// that refuses every warp `closed`, a player's warp into the closed siege's zone is answered
/// `WarpResult { siege }` with `not_open`, not the rule's code.
#[tokio::test]
async fn war_020_wld_102_a_closed_war_refuses_a_warp_before_warp_allowed() {
    let _timed = Timed::start("war_020_before_rule");
    let players: [Player; 2] = [("Admin", 1, 1), ("Walker", 1, 1)];
    let rules = RULES.replacen(
        "return {",
        "return {\n    warp_allowed=function(character, warp) return {kind=\"closed\"} end,",
        1,
    );
    let (social, _) = launch(content("[]", SIEGE).rules(&rules), &players, None, |_, _| {}).await;
    let (mut walker, npcs) = join(&social, "Walker", 1).await;
    walker.interact(npcs[&11]).unwrap();
    let S::WarpResult(result) = next(&mut walker, |m| matches!(m, S::WarpResult(_))).await else {
        unreachable!()
    };
    assert_eq!(
        (result.code, result.args.as_slice()),
        (p::WarpCode::Siege, ["not_open".to_owned()].as_slice()),
        "{result:?}"
    );
    drop(walker);
    assert_eq!(social.saved(social.ids[1]).await.zone, 1);
}

/// WAR-022, WAR-102: a member of the castle owner's clan who enters the world inside an open
/// siege's zone is one the siege admits, so it enters there and is not sent home.
#[tokio::test]
async fn war_022_102_a_defender_entering_the_world_in_an_open_siege_zone_stays_there() {
    let _timed = Timed::start("war_022_siege_entry");
    let players: [Player; 2] = [("Admin", 1, 1), ("Keeper", 1, 2)];
    let (social, _) = launch(content("[]", SIEGE), &players, None, |db, ids| {
        clan(db, &ids[1..], "Hawks", 1, 1, 0);
    })
    .await;
    let (mut gm, _) = join(&social, "Admin", 0).await;
    assert!(gm_reply(&mut gm, "castle owner 1 Hawks").await.ok);
    assert!(gm_reply(&mut gm, "war open 7").await.ok);
    let (mut keeper, _) = social.world_session("Keeper").await;
    let entered = keeper.select_character(social.ids[1].0).await.unwrap();
    assert_eq!(
        (entered.zone, entered.position[0], entered.position[2]),
        (2, 4.0, 4.0)
    );
    drop((gm, keeper));
    social.world.end().await;
}
