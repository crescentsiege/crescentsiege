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
             [[row]]\nid=11\nkind='npc'\nattackable=false\n[[row]]\nid=12\nkind='npc'\nattackable=false",
        )
        .file(
            "tables/npc_combat.csv",
            "id,hp_max,feature,aggression,menu,talk,talk_arg,shop\n7,20,castle_guard,peaceful,,auto,0,\n\
             8,20,,peaceful,1,auto,0,\n9,20,cloaks,peaceful,,auto,0,\n10,20,,peaceful,,auto,0,\n\
             11,20,,peaceful,,warp_list,1,\n12,20,,peaceful,,auto,0,1\n",
        )
        .file("tables/shops.toml", "[[row]]\nid=1")
        .file(
            "tables/shop_items.toml",
            "[[row]]\nshop=1\nitem=2001\npage=0\nplace=0\nprice=100",
        )
        .file(
            "tables/items.toml",
            "[[row]]\nid=1001\nname='item.test_blade'\ncategory='weapon'\nslots=[0]\n\
             [[row]]\nid=2001\nname='item.test_supply'\ncategory='other'\nstack_max=100",
        )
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
    let (mut bot, _) = social.world_session(name).await;
    let enter = bot.select_character(social.ids[index].0).await.unwrap();
    let S::CastleOwner(owner) = next(&mut bot, |m| matches!(m, S::CastleOwner(_))).await else {
        unreachable!()
    };
    assert_eq!(owner.castle, 1);
    let zone = bot.zone_ready(enter.zone).await.unwrap();
    (
        bot,
        zone.entities
            .into_iter()
            .filter(|entity| entity.kind != p::EntityKind::Player)
            .map(|entity| (entity.template, entity.id))
            .collect(),
    )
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
        // castle. None outside a clan.
        for (bot, offered) in [
            (&mut chief, &[1, 2, 4, 5, 6, 7][..]),
            (&mut member, &[1, 2, 4, 5, 6, 7]),
            (&mut novice, &[1, 2, 4, 5, 6, 7]),
            (&mut outsider, &[]),
        ] {
            bot.interact(npc).unwrap();
            let S::CloakList(list) = next(bot, |m| matches!(m, S::CloakList(_))).await else {
                unreachable!()
            };
            let ids: Vec<_> = list.cloaks.iter().map(|row| row.cloak).collect();
            assert_eq!(ids, offered);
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
        drop((chief, member, novice, outsider));
        social.world.end().await;
    }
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

/// WAR-103: a player outside the owner clan's alliance pays the castle's entry fee on a zone
/// change into one of its `fee_zones`, and one that cannot pay is refused `not_enough_money` as
/// WAR-020 refuses (WAR-140: `SystemMessage` `war.entry.not_enough_money`), on a zone change that
/// is not a warp too: an administrator with 10 money, the stored fee 20, changing to the keep
/// with `zone 2` is told so, its command fails and it keeps its money and zone.
#[tokio::test]
async fn war_103_a_zone_change_without_the_entry_fee_is_refused_not_enough_money() {
    let _timed = Timed::start("war_103_fee_refusal");
    let players: [Player; 1] = [("Admin", 1, 1)];
    let (social, _) = launch(content("[]", SIEGE), &players, None, |db, ids| {
        set_money(db, ids[0], 10);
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
    let (mut gm, _) = join(&social, "Admin", 0).await;
    gm.gm_command("zone 2").unwrap();
    next(
        &mut gm,
        |m| matches!(m, S::SystemMessage(message) if message.text == "war.entry.not_enough_money"),
    )
    .await;
    let S::GmResult(result) = next(&mut gm, |m| matches!(m, S::GmResult(_))).await else {
        unreachable!()
    };
    assert!(!result.ok, "{result:?}");
    drop(gm);
    let saved = social.saved(social.ids[0]).await;
    assert_eq!((saved.money, saved.zone), (10, 1));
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
