use cs_bot::proto::{self as p, ClientMessage as C, ServerMessage as S, SiegeOp as Op, WkcCode as Code};
use cs_storage::GmLevel;

use super::{
    super::clans::{Fixture, seed_clan},
    *,
};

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

const SERVICES: &str = r#"
format=1
start={position=[4,0,4], heading=0}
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

fn release(palette: &str) -> BuiltRelease {
    release_with(palette, SIEGE)
}

fn release_with(palette: &str, siege: &str) -> BuiltRelease {
    let war = format!("{siege}\n[cloaks]\ntint_min_tier=2\ntint_points=4");
    let social = format!("[clans]\ncloak_palette={palette}");
    build_synthetic_release(ReleaseOverrides {
        zone_rows: Some(zone_rows().replace("id = 1\n", "id = 1\nhome_nation=1\ntax_castle=1\ntax_town=0\n")),
        profile_values: Some(("war", &war)),
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks','war','social','npc']",
            ),
            ("profile/social.toml", social.as_str()),
            ("profile/npc.toml", "corpse_time=0.0"),
            ("zones/synthetic.cszsrv", SERVICES),
            ("zones/synthetic-second.cszsrv", KEEP),
            (
                "tables/npc_templates.toml",
                "[[row]]\nid=7\nkind='npc'\nattackable=false\n[[row]]\nid=8\nkind='npc'\nattackable=false\n[[row]]\nid=9\nkind='npc'\nattackable=false\n[[row]]\nid=10\nnation=2\n[[row]]\nid=11\nkind='npc'\nattackable=false\n[[row]]\nid=12\nkind='npc'\nattackable=false",
            ),
            (
                "tables/npc_combat.csv",
                "id,hp_max,feature,aggression,menu,talk,talk_arg,shop\n7,20,castle_guard,peaceful,,auto,0,\n8,20,,peaceful,1,auto,0,\n9,20,cloaks,peaceful,,auto,0,\n10,20,,peaceful,,auto,0,\n11,20,,peaceful,,warp_list,1,\n12,20,,peaceful,,auto,0,1\n",
            ),
            ("tables/shops.toml", "[[row]]\nid=1"),
            (
                "tables/shop_items.toml",
                "[[row]]\nshop=1\nitem=2001\npage=0\nplace=0\nprice=100",
            ),
            (
                "tables/items.toml",
                "[[row]]\nid=1001\nname='item.test_blade'\ncategory='weapon'\nslots=[0]\n[[row]]\nid=2001\nname='item.test_supply'\ncategory='other'\nstack_max=100",
            ),
            (
                "tables/inventory_areas.toml",
                "[[row]]\nid=0\nkey='worn'\nkind='worn'\n[[row]]\nid=1\nkey='bag'\nkind='bag'\nsize=4",
            ),
            (
                "tables/npc_menus.toml",
                "[[row]]\nid=1\nchoices=[{control='castle_admin',action='castle_admin',arg=1}]",
            ),
            ("tables/hostility.toml", "[[row]]\nid=3\nplayers='not_alliance'"),
            (
                "tables/war_objectives.csv",
                "id,war,index,kind,zone,link,nation\n1,7,3,monument,2,100,2",
            ),
            ("tables/clan_tiers.toml", "[[row]]\nid=1\n[[row]]\nid=2"),
            (
                "tables/clan_cloaks.toml",
                "[[row]]\nid=1\nplug_model=1\n[[row]]\nid=2\nplug_model=2\n[[row]]\nid=3\nplug_model=3\n[[row]]\nid=4\nplug_model=4\n[[row]]\nid=5\nplug_model=5\n[[row]]\nid=6\nplug_model=6\n[[row]]\nid=7\nplug_model=7",
            ),
            (
                "tables/clan_cloak_prices.csv",
                "cloak,price,clan_points,min_tier,max_grade,owner_only,listed\n1,25,0,1,0,false,true\n2,0,12,2,0,false,true\n3,0,0,1,0,false,false\n4,0,0,1,0,true,true\n5,0,80,1,0,false,true\n6,1000,0,1,0,false,true\n7,0,9223372036854775807,1,0,false,true",
            ),
            (
                "profile/rules/siege.luau",
                r#"return {
                siege_assault=function(castle, clan) return castle.id == 1 and clan.id > 0 end,
                shop_tax=function(character, shop, tax)
                    assert(tax.kind == "castle")
                    return tax.rate
                end,
                hit_chance=function() return "normal" end,
                damage=function() return {hp=100,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end,
            }"#,
            ),
        ]),
        ..Default::default()
    })
}

async fn join(fixture: &Fixture, name: &str, index: usize) -> (Bot, BTreeMap<u32, u32>) {
    let mut bot = world(&fixture.server, fixture.tls.clone(), name).await;
    let enter = bot.select_character(fixture.ids[index].0).await.unwrap();
    let S::CastleOwner(owner) = next(&mut bot, |msg| matches!(msg, S::CastleOwner(_))).await else {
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
        let S::NpcMenu(menu) = next(bot, |msg| matches!(msg, S::NpcMenu(_))).await else {
            unreachable!()
        };
        bot.send(C::NpcMenuChoice(p::NpcMenuChoice {
            npc,
            menu: menu.menu,
            choice: 0,
        }))
        .unwrap();
    }
    next(bot, |msg| matches!(msg, S::SiegeOpen(open) if open.npc == npc && open.castle == 1 && open.window == window)).await;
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

async fn ask(bot: &mut Bot, request: p::SiegeRequest, code: Code) -> p::SiegeReply {
    let op = request.op;
    bot.send(C::SiegeRequest(request)).unwrap();
    let S::SiegeReply(reply) = next(bot, |msg| matches!(msg, S::SiegeReply(_))).await else {
        unreachable!()
    };
    assert_eq!((reply.op, reply.code), (op, code), "{reply:?}");
    if code != Code::Ok {
        assert_eq!(reply.fee, None);
    }
    reply
}

fn money(fixture: &Fixture, index: usize) -> u64 {
    SqliteStorage::open_default(&fixture.database)
        .unwrap()
        .load_character(fixture.ids[index])
        .unwrap()
        .unwrap()
        .state
        .money
}

const MONUMENT_PRESENT: u8 = 1 << 3;
const MONUMENT_HOSTILE: u8 = 1 << 4;
const MONUMENT_MASK: u8 = MONUMENT_PRESENT | MONUMENT_HOSTILE;

fn monument_flags(message: &S, monument: u32, flags: u8) -> bool {
    matches!(message, S::EntityStanding(update)
        if update.id == monument && update.standing.flags & MONUMENT_MASK == flags)
}

#[tokio::test]
async fn t_war_12_registration_siege_ownership_and_tariff() {
    let delay = cs_storage::WriteDelayHandle::new(Duration::ZERO);
    let mut clock = None;
    let fixture = Fixture::launch_release(
        &release("[]"),
        &[
            ("Admin", 1, 1),
            ("Owner", 1, 1),
            ("Loser", 1, 1),
            ("Winner", 1, 1),
            ("Member", 1, 1),
            ("Outsider", 1, 1),
            ("Dropout", 1, 1),
            ("Guardmate", 1, 1),
        ],
        |db, ids, path| {
            db.set_gm_level(
                db.get_account_by_name("Admin").unwrap().unwrap().id,
                GmLevel::Administrator,
            )
            .unwrap();
            seed_clan(db, &[ids[1], ids[7]], "Bastion");
            seed_clan(db, &[ids[2]], "Ravens");
            seed_clan(db, &[ids[6]], "Sparrows");
            for (index, money) in [(4, 5), (6, 50)] {
                let mut character = db.load_character(ids[index]).unwrap().unwrap();
                character.state.money = money;
                db.save_character_state(character.id, &character.state).unwrap();
            }
            let winner = seed_clan(db, &[ids[3], ids[4]], "Falcons");
            rusqlite::Connection::open(path)
                .unwrap()
                .execute("UPDATE clans SET ranking=1 WHERE id=?", [winner])
                .unwrap();
        },
        |config| {
            config.limits.rate_war_burst = 64;
            clock = Some(config.war.set_clock_for_test(-1));
            config.war.siege.insert(
                1,
                cs_server::config::SiegeSchedule::new((4, "00:00"), (4, "00:01"), (4, "00:02")).unwrap(),
            );
        },
        Some(delay.clone()),
    )
    .await;
    let clock = clock.unwrap();
    let (mut gm, _) = join(&fixture, "Admin", 0).await;
    let (mut owner, npcs) = join(&fixture, "Owner", 1).await;
    let (mut loser, _) = join(&fixture, "Loser", 2).await;
    let (mut winner, _) = join(&fixture, "Winner", 3).await;
    let (mut member, _) = join(&fixture, "Member", 4).await;
    let (mut outsider, _) = join(&fixture, "Outsider", 5).await;
    let (mut dropout, _) = join(&fixture, "Dropout", 6).await;
    let (mut guardmate, _) = join(&fixture, "Guardmate", 7).await;
    let guard = npcs[&7];
    let admin = npcs[&8];

    assert!(command(&mut gm, "castle owner 1 Bastion").await.0);
    next(&mut winner, |msg| {
        matches!(msg, S::CastleOwner(owner)
        if owner.owner.as_ref().is_some_and(|clan| clan.name == "Bastion"))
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

    clock.set(0);
    ask(&mut owner, request(guard, Op::Apply), Code::NotAllowed).await;
    ask(&mut member, request(guard, Op::Apply), Code::NotLeader).await;
    ask(&mut outsider, request(guard, Op::Apply), Code::NotMember).await;
    ask(&mut winner, request(guard, Op::Cancel), Code::Nothing).await;
    ask(&mut winner, request(guard, Op::Assault), Code::NotAllowed).await;
    let mut invalid = request(guard, Op::Apply);
    invalid.fee = Some(30);
    ask(&mut winner, invalid, Code::Invalid).await;
    assert_eq!(
        ask(&mut loser, request(guard, Op::Apply), Code::Ok).await.fee,
        Some(30)
    );
    assert_eq!(
        slowed_war_write(&delay, ask(&mut winner, request(guard, Op::Apply), Code::Ok))
            .await
            .fee,
        Some(30)
    );
    ask(&mut winner, request(guard, Op::Apply), Code::Already).await;
    ask(&mut dropout, request(guard, Op::Apply), Code::Ok).await;
    assert_eq!(
        slowed_war_write(&delay, ask(&mut dropout, request(guard, Op::Cancel), Code::Ok))
            .await
            .fee,
        Some(30)
    );
    ask(&mut dropout, request(guard, Op::Apply), Code::NotEnoughMoney).await;
    assert_eq!(money(&fixture, 6), 20);
    assert_eq!(money(&fixture, 3), 70);

    open(&mut owner, admin, p::SiegeWindow::Administration).await;
    ask(&mut owner, request(admin, Op::SetFee), Code::Invalid).await;
    ask(&mut owner, request(admin, Op::Collect), Code::Nothing).await;
    let mut rate = request(admin, Op::SetRate);
    rate.town = Some(0);
    rate.rate = Some(21);
    ask(&mut owner, rate.clone(), Code::Invalid).await;
    rate.rate = Some(17);
    assert_eq!(
        slowed_war_write(&delay, ask(&mut owner, rate, Code::Ok))
            .await
            .rates[0]
            .rate,
        17
    );
    let mut fee = request(admin, Op::SetFee);
    fee.fee = Some(23);
    ask(&mut owner, fee.clone(), Code::Invalid).await;
    fee.fee = Some(i64::MAX as u64 + 3); // A multiple of ten beyond the WAR-106 cap.
    ask(&mut owner, fee.clone(), Code::Invalid).await;
    fee.fee = Some(20);
    assert_eq!(
        slowed_war_write(&delay, ask(&mut owner, fee, Code::Ok)).await.fee,
        Some(20)
    );

    clock.set(60);
    ask(&mut winner, request(guard, Op::Apply), Code::NotOpen).await;
    timeout(WAIT, async {
        loop {
            let db = SqliteStorage::open_default(&fixture.database).unwrap();
            if db
                .castles(WORLD)
                .unwrap()
                .first()
                .is_some_and(|castle| castle.selected)
            {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let applicants = ask(&mut winner, request(guard, Op::Challengers), Code::Ok).await;
    assert_eq!(
        (applicants.applicants, applicants.chosen, applicants.own_listed),
        (2, 1, true)
    );
    assert_eq!(
        fixture
            .sql()
            .query_row(
                "SELECT money FROM letters WHERE receiver=?",
                [fixture.ids[2].0 as i64],
                |row| row.get::<_, Vec<u8>>(0)
            )
            .unwrap(),
        30u64.to_be_bytes()
    );

    loser.mail_list_request().unwrap();
    let S::MailList(mail) = next(&mut loser, |msg| matches!(msg, S::MailList(_))).await else {
        unreachable!()
    };
    let id = mail.letters.first().unwrap().id;
    loser.mail_take(p::MailTake { id }).unwrap();
    super::super::clans::result(&mut loser, p::SocialAction::MailTake, p::SocialCode::Ok).await;
    assert_eq!(money(&fixture, 2), 100);

    clock.set(120);
    next(
        &mut winner,
        |msg| matches!(msg, S::WarState(state) if state.war == 7 && state.state == p::WarPhase::Open),
    )
    .await;
    for bot in [&loser, &winner, &member, &owner, &guardmate] {
        bot.interact(npcs[&11]).unwrap();
    }
    next(&mut loser, |msg| {
        matches!(msg, S::WarpResult(result) if result.code == p::WarpCode::Siege
        && result.args == ["not_allowed"])
    })
    .await;
    next(
        &mut winner,
        |msg| matches!(msg, S::ZoneChange(change) if change.zone == 2),
    )
    .await;
    next(
        &mut winner,
        |msg| matches!(msg, S::CastleOwner(owner) if owner.castle == 1),
    )
    .await;
    next(&mut member, |msg| {
        matches!(msg, S::WarpResult(result) if result.code == p::WarpCode::Siege
        && result.args == ["not_enough_money"])
    })
    .await;
    // A defender in the castle town receives the opening update before it enters the monument's interest.
    let S::EntityStanding(opening) = next(&mut owner, |msg| {
        matches!(msg, S::EntityStanding(standing)
            if standing.standing.flags & MONUMENT_PRESENT != 0)
    })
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
        monument,
    );
    assert!(
        winner_entry
            .war_events
            .iter()
            .any(|message| { monument_flags(message, monument, MONUMENT_PRESENT | MONUMENT_HOSTILE) })
    );
    for bot in [&mut owner, &mut guardmate] {
        next(
            bot,
            |msg| matches!(msg, S::ZoneChange(change) if change.zone == 2),
        )
        .await;
        let defender_entry = bot.zone_ready(2).await.unwrap();
        assert!(
            defender_entry
                .war_events
                .iter()
                .any(|message| { monument_flags(message, monument, MONUMENT_PRESENT) })
        );
    }

    assert!(command(&mut gm, "clan remove Guardmate").await.0);
    next(&mut guardmate, |message| {
        monument_flags(message, monument, MONUMENT_MASK)
    })
    .await;

    assert_eq!(money(&fixture, 3), 45);
    winner.attack_start(monument).unwrap();
    next(
        &mut winner,
        |msg| matches!(msg, S::WarObjectiveChange(change) if change.index == 3 && change.owner == 1),
    )
    .await;
    next(&mut winner, |message| {
        monument_flags(message, monument, MONUMENT_PRESENT)
    })
    .await;
    next(&mut owner, |message| {
        monument_flags(message, monument, MONUMENT_MASK)
    })
    .await;
    assert!(command(&mut gm, "war close 7").await.0);
    for bot in [&mut winner, &mut owner, &mut guardmate] {
        next(bot, |message| monument_flags(message, monument, 0)).await;
    }
    next(&mut owner, |msg| {
        matches!(msg, S::CastleOwner(owner)
        if owner.owner.as_ref().is_some_and(|clan| clan.name == "Falcons"))
    })
    .await;
    next(
        &mut winner,
        |msg| matches!(msg, S::ZoneChange(change) if change.zone == 1),
    )
    .await;
    winner.zone_ready(1).await.unwrap();
    next(
        &mut owner,
        |msg| matches!(msg, S::ZoneChange(change) if change.zone == 1),
    )
    .await;
    owner.zone_ready(1).await.unwrap();
    open(&mut owner, admin, p::SiegeWindow::Administration).await;
    open(&mut winner, admin, p::SiegeWindow::Administration).await;
    let tariff = ask(&mut winner, request(admin, Op::Tariff), Code::Ok).await;
    assert_eq!(
        tariff.rates.iter().map(|row| row.rate).collect::<Vec<_>>(),
        [7, 7]
    );
    assert_eq!(tariff.collected, Some(20));
    assert_eq!(tariff.fee, Some(20));
    assert!(command(&mut gm, "money 1000000000000 Winner").await.0);
    ask(&mut winner, request(admin, Op::Collect), Code::MoneyLimit).await;
    assert!(command(&mut gm, "money 45 Winner").await.0);

    assert_eq!(
        slowed_war_write(&delay, ask(&mut winner, request(admin, Op::Collect), Code::Ok))
            .await
            .collected,
        Some(20)
    );
    assert_eq!(money(&fixture, 3), 65);
    assert!(command(&mut gm, "kill Outsider").await.0);
    next(&mut outsider, |msg| matches!(msg, S::Death(_))).await;
    buy(&mut outsider, npcs[&9], 1, 0, Code::Dead).await;
    ask(&mut owner, request(admin, Op::Tariff), Code::NotAllowed).await;
    fixture.server.shutdown().await.unwrap();
}

async fn buy(bot: &mut Bot, npc: u32, cloak: u16, colour: u32, code: Code) {
    bot.send(C::CloakBuy(p::CloakBuy { npc, cloak, colour })).unwrap();
    let S::CloakResult(result) = next(bot, |msg| matches!(msg, S::CloakResult(_))).await else {
        unreachable!()
    };
    assert_eq!((result.cloak, result.code), (cloak, code));
}

#[tokio::test]
async fn t_war_12_castle_shop_tax_settlement_and_rate_reset() {
    let siege = SIEGE.replace("rate_default=7", "rate_default=7\ntax_max=25");
    let fixture = Fixture::launch_release(
        &release_with("[]", &siege),
        &[
            ("Admin", 1, 1),
            ("Owner", 1, 1),
            ("Successor", 1, 1),
            ("Buyer", 1, 1),
        ],
        |db, ids, _| {
            db.set_gm_level(
                db.get_account_by_name("Admin").unwrap().unwrap().id,
                GmLevel::Administrator,
            )
            .unwrap();
            seed_clan(db, &[ids[1]], "Bastion");
            seed_clan(db, &[ids[2]], "Falcons");
            let mut buyer = db.load_character(ids[3]).unwrap().unwrap();
            buyer.state.money = 600;
            db.save_character_state(buyer.id, &buyer.state).unwrap();
        },
        |_| {},
        None,
    )
    .await;
    let (mut gm, _) = join(&fixture, "Admin", 0).await;
    let (mut owner, npcs) = join(&fixture, "Owner", 1).await;
    let (mut buyer, _) = join(&fixture, "Buyer", 3).await;
    let admin = npcs[&8];
    let shop = npcs[&12];
    assert!(command(&mut gm, "castle owner 1 Bastion").await.0);
    open(&mut owner, admin, p::SiegeWindow::Administration).await;
    let mut rate = request(admin, Op::SetRate);
    rate.town = Some(0);
    rate.rate = Some(17);
    ask(&mut owner, rate, Code::Ok).await;

    let db = SqliteStorage::open_default(&fixture.database).unwrap();
    let balances = || {
        let buyer = db.load_character(fixture.ids[3]).unwrap().unwrap();
        let count: u32 = buyer
            .state
            .inventory
            .iter()
            .filter(|slot| slot.item.item == 2001)
            .map(|slot| slot.item.count)
            .sum();
        let castle = db.castles(buyer.world).unwrap().into_iter().next().unwrap();
        (buyer.state.money, count, castle.collected)
    };
    assert_eq!(balances(), (600, 0, 0));
    assert_shop_quote(&mut buyer, shop, 17, 117).await;
    buy_supply(&mut buyer, shop, 1, 117, p::ItemCode::Ok).await;
    assert_eq!(balances(), (483, 1, 17));

    assert!(command(&mut gm, "castle owner 1 Falcons").await.0);
    next(
        &mut buyer,
        |msg| matches!(msg, S::ZoneRules(row) if row.tax_percent == 7),
    )
    .await;
    buy_supply(&mut buyer, shop, 2, 117, p::ItemCode::PriceChanged).await;
    assert_eq!(balances(), (483, 1, 17));
    assert_shop_quote(&mut buyer, shop, 7, 107).await;
    buy_supply(&mut buyer, shop, 3, 107, p::ItemCode::Ok).await;
    assert_eq!(balances(), (376, 2, 24));
    buy_supply(&mut buyer, shop, 4, 107, p::ItemCode::Ok).await;
    assert_eq!(balances(), (269, 3, 25));
    fixture.server.shutdown().await.unwrap();
}

async fn assert_shop_quote(bot: &mut Bot, npc: u32, tax: i16, price: u64) {
    bot.interact(npc).unwrap();
    let S::ShopOpen(quote) = next(bot, |msg| matches!(msg, S::ShopOpen(row) if row.npc == npc)).await else {
        unreachable!()
    };
    assert_eq!(quote.tax_percent, tax);
    assert_eq!(quote.entries[0].price, price);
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
    let S::ItemResult(reply) = next(bot, |msg| matches!(msg, S::ItemResult(row) if row.seq == seq)).await
    else {
        unreachable!()
    };
    assert_eq!(reply.code, expected);
}

#[tokio::test]
async fn t_war_12_cloak_money_points_palette_repaint_and_free_colour() {
    let delay = cs_storage::WriteDelayHandle::new(Duration::ZERO);
    for (palette, colour, repaint) in [
        ("[1193046,1122867]", 0x123456, 0x112233),
        ("[]", 0x0abcde, 0x012345),
    ] {
        let fixture = Fixture::launch_release(
            &release(palette),
            &[
                ("Chief", 1, 1),
                ("Member", 1, 1),
                ("Novice", 1, 1),
                ("Outsider", 1, 1),
            ],
            |db, ids, path| {
                let chief = seed_clan(db, &[ids[0], ids[1]], "Falcons");
                seed_clan(db, &[ids[2]], "Sparrows");
                rusqlite::Connection::open(path)
                    .unwrap()
                    .execute(
                        "UPDATE clans SET tier=2, points=? WHERE id=?",
                        rusqlite::params![40u64.to_be_bytes(), chief],
                    )
                    .unwrap();
            },
            |config| config.limits.rate_war_burst = 64,
            Some(delay.clone()),
        )
        .await;
        let (mut chief, npcs) = join(&fixture, "Chief", 0).await;
        let (mut member, _) = join(&fixture, "Member", 1).await;
        let (mut novice, _) = join(&fixture, "Novice", 2).await;
        let (mut outsider, _) = join(&fixture, "Outsider", 3).await;
        let npc = npcs[&9];
        buy(&mut chief, npc, 1, 0, Code::NotAllowed).await;
        for bot in [&mut chief, &mut member, &mut novice, &mut outsider] {
            bot.interact(npc).unwrap();
            let S::CloakList(list) = next(bot, |msg| matches!(msg, S::CloakList(_))).await else {
                unreachable!()
            };
            assert!(list.cloaks.iter().all(|row| row.cloak != 3 && row.cloak != 4));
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
            buy(&mut chief, npc, 1, 0x445566, Code::NotAllowed).await;
        }
        slowed_war_write(&delay, buy(&mut chief, npc, 1, 0, Code::Ok)).await;
        assert_eq!(money(&fixture, 0), 75);
        buy(&mut chief, npc, 2, colour, Code::Ok).await;
        slowed_war_write(&delay, buy(&mut chief, npc, 2, repaint, Code::Ok)).await;
        assert_eq!(money(&fixture, 0), 75);
        let state = fixture
            .sql()
            .query_row(
                "SELECT cloak, cloak_colour, points FROM clans WHERE name='Falcons'",
                [],
                |row| {
                    Ok((
                        row.get::<_, u16>(0)?,
                        row.get::<_, u32>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(state, (2, repaint, 20u64.to_be_bytes().to_vec()));
        let logs: i64 = fixture
            .sql()
            .query_row("SELECT COUNT(*) FROM cloak_purchases", [], |row| row.get(0))
            .unwrap();
        assert_eq!(logs, 3);
        fixture.server.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn t_war_12_full_registration_gm_open_assault_and_owner_only_cloak() {
    use cs_storage::castles::{Castle, CastleCommit, SiegeApplicant};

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
    let delay = cs_storage::WriteDelayHandle::new(Duration::ZERO);
    let fixture = Fixture::launch_release(
        &release_with("[]", &siege),
        &[("Admin", 1, 1), ("Chief", 1, 1), ("Rival", 1, 1)],
        |db, ids, _| {
            db.set_gm_level(
                db.get_account_by_name("Admin").unwrap().unwrap().id,
                GmLevel::Administrator,
            )
            .unwrap();
            seed_clan(db, &[ids[1]], "Falcons");
            seed_clan(db, &[ids[2]], "Hawks");
            // Applications from clans which disbanded while registration was open.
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
        },
        |config| {
            config.war.set_clock_for_test(0);
            config.war.siege.insert(
                1,
                cs_server::config::SiegeSchedule::new((4, "00:00"), (4, "00:01"), (4, "00:02")).unwrap(),
            );
        },
        Some(delay.clone()),
    )
    .await;

    let (mut gm, _) = join(&fixture, "Admin", 0).await;
    let (mut chief, npcs) = join(&fixture, "Chief", 1).await;
    let guard = npcs[&7];
    open(&mut chief, guard, p::SiegeWindow::Guard).await;
    ask(&mut chief, request(guard, Op::Apply), Code::Full).await;
    assert_eq!(money(&fixture, 1), 100);

    assert!(command(&mut gm, "war open 7").await.0);
    ask(&mut chief, request(guard, Op::Apply), Code::NotOpen).await;
    ask(&mut chief, request(guard, Op::Assault), Code::Busy).await;
    assert!(command(&mut gm, "war close 7").await.0);
    next(
        &mut chief,
        |msg| matches!(msg, S::WarState(state) if state.war == 7 && state.state == p::WarPhase::Closed),
    )
    .await;
    slowed_war_write(&delay, ask(&mut chief, request(guard, Op::Assault), Code::Ok)).await;
    let db = SqliteStorage::open_default(&fixture.database).unwrap();
    let clan = fixture
        .server
        .clans(WORLD)
        .unwrap()
        .membership(fixture.ids[1])
        .unwrap()
        .clan;
    let stored = db.stored_wars(WORLD).unwrap();
    assert_eq!(stored.instances[0].progress.siege_challengers, [clan]);

    assert!(command(&mut gm, "castle owner 1 Falcons").await.0);
    chief.interact(npcs[&9]).unwrap();
    next(
        &mut chief,
        |msg| matches!(msg, S::CloakList(list) if list.cloaks.iter().any(|row| row.cloak == 4)),
    )
    .await;
    buy(&mut chief, npcs[&9], 4, 0, Code::Ok).await;
    assert!(command(&mut gm, "castle owner 1 Hawks").await.0);
    let cloak = fixture
        .sql()
        .query_row("SELECT cloak FROM clans WHERE id=?", [clan], |row| {
            row.get::<_, u16>(0)
        })
        .unwrap();
    assert_eq!(cloak, 0);
    assert!(command(&mut gm, "war close 7").await.0);
    fixture.server.shutdown().await.unwrap();
}
