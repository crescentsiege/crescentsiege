use super::*;
use crate::m8_exit::rules::Rules;
use toml::Value;

const PRICE: u64 = 100;
const MALL_CLOCK: i64 = 4_102_444_800;
const TITLE: &str = "Exit provisions";

struct Setup {
    zone: ZoneId,
    stack: u32,
    offer: u32,
    time: i64,
    inputs: Inputs,
}

fn prepare(
    content: &ContentBundle,
    nation: u8,
    inputs: Inputs,
    overlay: &mut Overlay,
) -> Result<Setup, &'static str> {
    let forbidden = content.profile.list("stall.forbidden_zones").unwrap();
    let zone = inputs
        .zone(content, nation)
        .find(|zone| !forbidden.contains(&cs_profile::ProfileValue::Int((*zone).into())))
        .ok_or_else(|| {
            assert!(
                inputs.get::<ZoneId>("ZONE").is_none(),
                "CS_M13_EXIT_ZONE forbids stalls"
            );
            "no hosted zone permits stalls"
        })?;
    let chosen_stack: Option<u32> = inputs.get("STALL_ITEM");
    let give_count = inputs.get("GIVE_COUNT").unwrap_or(5);
    let stack = rows(content, "items")
        .filter(|row| {
            chosen_stack.is_none_or(|stack| id(*row, "id") == Some(stack))
                && tradeable(*row)
                && number(*row, "stack_max").unwrap_or_default() >= give_count
                && number(*row, "lifetime").unwrap_or_default() == 0
        })
        .find_map(|row| id(row, "id"))
        .ok_or_else(|| {
            assert!(chosen_stack.is_none(), "CS_M13_EXIT_STALL_ITEM is unavailable");
            "no tradeable stack of the requested size"
        })?;
    let chosen_offer: Option<u32> = inputs.get("OFFER");
    let (offer, time) = if let Some(row) = rows(content, "mall_offers")
        .find(|row| chosen_offer.is_none_or(|offer| id(*row, "id") == Some(offer)))
    {
        if row.get("shown") == Some(Cell::Bool(false)) {
            assert!(chosen_offer.is_none(), "CS_M13_EXIT_OFFER is hidden");
            return Err("the lowest-ID mall offer is hidden");
        }
        let time = (MALL_CLOCK as u64)
            .max(number(row, "from").unwrap_or(0))
            .min(number(row, "until").map_or(u64::MAX, |until| until.saturating_sub(1)));
        (
            id(row, "id").unwrap(),
            time.try_into()
                .map_err(|_| "mall offer has no usable timestamp")?,
        )
    } else {
        assert!(
            rows(content, "mall_offers").next().is_none(),
            "CS_M13_EXIT_OFFER is unavailable"
        );
        let offer = chosen_offer.unwrap_or(1);
        let item = inputs.get("MALL_ITEM").unwrap_or(stack);
        let count = inputs.get("MALL_COUNT").unwrap_or(1u32);
        let price = inputs.get("POINTS").unwrap_or(9u64);
        let limit = inputs
            .get::<u32>("MALL_LEFT")
            .map_or(0, |left| left.checked_add(1).unwrap());
        overlay.table(
            content,
            "mall_offers",
            &format!("[[row]]\nid={offer}\nitem={item}\ncount={count}\nprice={price}\npage=0\nplace=0\nlifetime=60\nlimit={limit}"),
        );
        (offer, MALL_CLOCK)
    };
    overlay.values(
        content,
        "stalls",
        PackRole::Both,
        &[
            ("stall.enabled", Value::Boolean(true)),
            ("mall.enabled", Value::Boolean(true)),
        ],
    );
    if let Some(delivery) = inputs.get::<String>("MALL_DELIVERY") {
        assert!(delivery == "bag", "T-MCS-09 requires bag delivery");
    }
    overlay.values(
        content,
        "stalls_world",
        PackRole::Server,
        &[("mall.deliver", Value::String("bag".into()))],
    );
    println!("T-MCS-09 zone={zone} stall_item={stack} mall_offer={offer}");
    Ok(Setup {
        zone,
        stack,
        offer,
        time,
        inputs,
    })
}

async fn places(peer: &mut Peer, realm: &Realm, seq: u16, state: StallState, count: usize) -> StallPlaces {
    let places = peer
        .before(realm, seq, "StallPlaces", |msg| match msg {
            ServerMessage::StallPlaces(value) => Some(value.clone()),
            _ => None,
        })
        .await;
    assert_eq!((places.state, places.places.len()), (state, count));
    places
}

async fn sign(
    peer: &mut Peer,
    realm: &Realm,
    owner: EntityId,
    open: bool,
    seq: u16,
    title: &str,
    inputs: Inputs,
) {
    peer.before(realm, seq, "StallSign", |msg| match msg {
        ServerMessage::StallSign(sign) if sign.owner == owner && sign.open == open => {
            assert_eq!(sign.title, if open { title } else { "" });
            if open {
                inputs.check("STYLE", sign.style);
                inputs.check("BOARD_PLACES", sign.board.len());
            }
            Some(())
        }
        _ => None,
    })
    .await;
}

async fn contents(peer: &mut Peer, realm: &Realm, owner: EntityId, seq: u16) -> StallContents {
    let contents = peer
        .before(realm, seq, "StallContents", |msg| match msg {
            ServerMessage::StallContents(value) => Some(value.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        (contents.owner, contents.open, contents.code),
        (owner, true, ItemCode::Ok)
    );
    contents
}

async fn stall(realm: &Realm, setup: &Setup, a: &mut Peer, b: &mut Peer, gm: &mut Peer) {
    let inputs = setup.inputs;
    let level = inputs.get("LEVEL").unwrap_or(2);
    let title = inputs.get::<String>("TITLE").unwrap_or_else(|| TITLE.into());
    let price = inputs.get("UNIT_PRICE").unwrap_or(PRICE);
    let give_count = inputs.get("GIVE_COUNT").unwrap_or(5u32);
    let listed = inputs.get("LIST_COUNT").unwrap_or(3u32);
    let bought_count = inputs.get("BUY_COUNT").unwrap_or(2u32);
    assert!(
        give_count >= listed && listed > bought_count && bought_count > 0,
        "T-MCS-09 requires a partial sale"
    );
    let remaining = listed - bought_count;
    let seller_left = give_count - bought_count;
    inputs.check("SELLER_LEFT", seller_left);
    let total = u64::from(bought_count).checked_mul(price).unwrap();
    let starting_a = inputs.get("A_COPPER").unwrap_or(0u64);
    let starting_b = inputs.get("B_COPPER").unwrap_or(total);
    let buyer_left = starting_b
        .checked_sub(total)
        .expect("insufficient CS_M13_EXIT_B_COPPER");

    gm.level(realm, a, level).await;
    gm.level(realm, b, level).await;
    let (at, inst) = gm.give(realm, a, setup.stack, give_count).await;
    assert_eq!(inst.count, give_count);
    let serial = inst.serial;
    gm.money(realm, a, starting_a).await;
    gm.money(realm, b, starting_b).await;
    a.bot.stall_open(StallOpen { seq: 1 }).unwrap();
    places(a, realm, 1, StallState::SettingUp, 0).await;
    a.ok(realm, 1).await;
    a.bot
        .stall_add(StallAdd {
            seq: 2,
            place: 0,
            at: at.clone(),
            serial,
            count: listed,
            price,
        })
        .unwrap();
    let placed = places(a, realm, 2, StallState::SettingUp, 1).await;
    let place = &placed.places[0];
    assert_eq!(
        (&place.at, place.serial, place.count, place.price),
        (&at, serial, listed, price)
    );
    a.ok(realm, 2).await;
    a.bot
        .stall_start(StallStart {
            seq: 3,
            title: title.clone(),
        })
        .unwrap();
    places(a, realm, 3, StallState::Open, 1).await;
    let owner = a.entity;
    sign(a, realm, owner, true, 3, &title, inputs).await;
    a.ok(realm, 3).await;
    sign(b, realm, owner, true, 0, &title, inputs).await;

    b.bot.stall_browse(StallBrowse { seq: 1, owner }).unwrap();
    let listing = contents(b, realm, owner, 1).await.places.remove(0);
    assert_eq!(
        (listing.inst.serial, listing.inst.count, listing.price),
        (serial, listed, price)
    );
    b.ok(realm, 1).await;
    let rules = Rules::load(realm.server.content());
    if rules.is_scripted("stall_fee") {
        realm
            .command(setup.zone, Command::WatchRuleInputs(vec!["stall_fee".into()]))
            .await;
    }
    b.bot
        .stall_buy(StallBuy {
            seq: 2,
            owner,
            place: listing.place,
            serial,
            count: bought_count,
            price,
            to: None,
        })
        .unwrap();
    let received = b.inventory(realm, InventoryReason::Stall, 2).await;
    assert!(received.money == Some(buyer_left), "wrong stall debit");
    let bought = received
        .changes
        .iter()
        .find_map(|slot| slot.inst.as_ref())
        .unwrap();
    assert!(bought.serial != serial && bought.item == setup.stack && bought.count == bought_count);
    b.ok(realm, 2).await;
    let refreshed = contents(b, realm, owner, 0).await.places.remove(0);
    assert_eq!((refreshed.inst.serial, refreshed.inst.count), (serial, remaining));

    let fee = if rules.is_scripted("stall_fee") {
        let Reply::RuleInputs(mut calls) = realm.command(setup.zone, Command::TakeRuleInputs).await else {
            panic!("missing stall_fee inputs");
        };
        let calls = calls.remove("stall_fee").unwrap();
        assert_eq!(calls.len(), 1);
        let fee = rules.evaluate("stall_fee", &calls[0]);
        fee.as_int()
            .and_then(|fee| u64::try_from(fee).ok())
            .or_else(|| fee.as_str()?.parse().ok())
            .unwrap_or_default()
            .min(total)
    } else {
        0
    };
    inputs.check("FEE", fee);
    let net = total - fee;
    let payout = a.inventory(realm, InventoryReason::Stall, 0).await;
    assert!(
        payout.money.unwrap_or(starting_a) == starting_a + net,
        "wrong stall payout"
    );
    assert!(payout.changes.iter().any(|slot| {
        slot.inst
            .as_ref()
            .is_some_and(|inst| inst.serial == serial && inst.count == seller_left)
    }));
    assert_eq!(
        places(a, realm, 0, StallState::Open, 1).await.places[0].count,
        remaining
    );
    a.receive(realm, "StallSold", |msg| match msg {
        ServerMessage::StallSold(sold) => {
            assert!(
                sold.buyer == B
                    && sold.item == setup.stack
                    && sold.count == bought_count
                    && sold.price == price
                    && sold.received == net
            );
            Some(())
        }
        _ => None,
    })
    .await;

    b.bot.stall_leave().unwrap();
    b.sync(realm).await;
    a.bot.stall_close().unwrap();
    places(a, realm, 0, StallState::None, 0).await;
    sign(a, realm, owner, false, 0, &title, inputs).await;
    sign(b, realm, owner, false, 0, &title, inputs).await;
    let to = Pos {
        area: at.area,
        index: at.index + 1,
    };
    a.bot
        .move_item(ItemMove {
            seq: 4,
            from: at,
            to: to.clone(),
            serial,
            count: seller_left,
        })
        .unwrap();
    let moved = a.inventory(realm, InventoryReason::Move, 4).await;
    assert!(moved.changes.iter().any(|slot| {
        slot.pos == to
            && slot
                .inst
                .as_ref()
                .is_some_and(|inst| inst.serial == serial && inst.count == seller_left)
    }));
    a.ok(realm, 4).await;
    let rows: Vec<(i64, Option<u32>, Option<u32>)> = realm
        .db
        .prepare("SELECT money, item, count FROM item_log WHERE kind='stall' ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut expected = vec![
        (0, Some(setup.stack), Some(bought_count)),
        (net as i64, None, None),
    ];
    if fee != 0 {
        expected.push((fee as i64, None, None));
    }
    assert!(rows == expected, "stall audit differs");
}

async fn mall(realm: &Realm, setup: &Setup, b: &mut Peer, gm: &mut Peer) {
    realm.command(setup.zone, Command::MallTime(setup.time)).await;
    let content = realm.server.content();
    let row = content.tables["mall_offers"].get(setup.offer).unwrap();
    let price = number(row, "price").unwrap();
    let inputs = setup.inputs;
    inputs.check("POINTS", price);
    let item = id(row, "item").unwrap();
    let count = id(row, "count").unwrap();
    let state = id(row, "state").unwrap();
    inputs.check("MALL_ITEM", item);
    inputs.check("MALL_COUNT", count);
    let points = inputs.get("POINTS").unwrap_or(price);
    let lifetime = number(row, "lifetime").unwrap();
    let lifetime = if lifetime == 0 {
        content.tables["items"]
            .get(item)
            .and_then(|row| number(row, "lifetime"))
            .unwrap_or(0)
            * 60
    } else {
        lifetime
    };
    let expires = (lifetime != 0).then_some(setup.time as u64 + lifetime);
    println!("T-MCS-09 mall_item={item}");
    gm.gm(realm, "mallpoints", &format!("mallpoints +{points} {B}"))
        .await;
    b.bot.mall_request(MallRequest { seq: 3 }).unwrap();
    let offer = b
        .before(realm, 3, "MallOpen", |msg| match msg {
            ServerMessage::MallOpen(open) => {
                assert!(open.balance == points);
                let offer = open
                    .offers
                    .iter()
                    .find(|offer| offer.offer == setup.offer)
                    .expect("mall has no offers");
                assert!(
                    offer.offer == setup.offer
                        && offer.item == item
                        && offer.count == count
                        && offer.price == price
                        && u32::from(offer.state) == state
                );
                if let Some(left) = inputs.get::<u32>("MALL_LEFT") {
                    assert_eq!(offer.left, left.checked_add(1));
                }
                Some(offer.offer)
            }
            _ => None,
        })
        .await;
    b.ok(realm, 3).await;
    b.bot.mall_buy(MallBuy { seq: 4, offer, price }).unwrap();
    let update = b.inventory(realm, InventoryReason::Mall, 4).await;
    let bags = bag_areas(content);
    assert!(
        update
            .changes
            .iter()
            .filter(|change| change.inst.as_ref().is_some_and(|inst| inst.item == item))
            .all(|change| bags.contains(&change.pos.area)),
        "mall delivery left the bag"
    );
    let delivered: Vec<_> = update
        .changes
        .iter()
        .filter_map(|change| change.inst.as_ref())
        .filter(|inst| inst.item == item)
        .collect();
    assert!(!delivered.is_empty());
    for inst in &delivered {
        assert!(
            u32::from(inst.state) == state && inst.expires == expires,
            "mall delivery state or expiry differs"
        );
    }
    let log: (i64, i64, u32, String) = realm
        .db
        .query_row(
            "SELECT amount, balance, offer, serials FROM mall_log WHERE kind='buy' AND character=?",
            [b.id.0 as i64],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert!(log.0 == -(price as i64) && log.1 == 0 && log.2 == offer);
    let serials: Vec<u64> = serde_json::from_str(&log.3).unwrap();
    assert!(serials == delivered.iter().map(|inst| inst.serial).collect::<Vec<_>>());
    if let Some(left) = inputs.get::<u32>("MALL_LEFT") {
        let purchases: u32 = realm.db.query_row(
            "SELECT count FROM mall_purchases JOIN mall_log USING (account, offer) WHERE mall_log.kind='buy' AND character=? AND offer=?",
            rusqlite::params![b.id.0 as i64, offer],
            |row| row.get(0),
        ).unwrap();
        assert_eq!(id(row, "limit").unwrap().checked_sub(purchases), Some(left));
    }
    let saved = realm.saved(b).await;
    let fitted: u32 = saved
        .inventory
        .iter()
        .filter(|slot| slot.item.item == item)
        .map(|slot| slot.item.count)
        .sum();
    assert!(
        fitted
            == count
                + if item == setup.stack {
                    inputs.get("BUY_COUNT").unwrap_or(2)
                } else {
                    0
                },
        "wrong mall delivery count"
    );
    b.before(realm, 4, "MallBalance", |msg| match msg {
        ServerMessage::MallBalance(balance) => {
            assert_eq!(balance.balance, 0);
            Some(())
        }
        _ => None,
    })
    .await;
    b.ok(realm, 4).await;
    let before = b.trace.len();
    b.bot.mall_close().unwrap();
    b.sync(realm).await;
    assert!(
        !b.trace[before..]
            .iter()
            .any(|msg| matches!(msg, ServerMessage::MallClosed(_) | ServerMessage::ItemResult(_)))
    );
}

async fn run(realm: &Realm, setup: &Setup) -> [Peer; 2] {
    let anchor = realm.anchor(setup.zone);
    let factor = setup.inputs.get("FACTOR");
    let factor_pos = setup.inputs.coordinates("FACTOR_XYZ");
    let anchor = if let Some(factor) = factor {
        let (_, position) = realm.npc(setup.zone, factor, factor_pos).await;
        position
    } else {
        factor_pos.unwrap_or(anchor)
    };
    let [x, y, z] = anchor;
    let [ax, az] = setup.inputs.coordinates("A_XZ").unwrap_or([x, z + 0.1]);
    let [bx, bz] = setup.inputs.coordinates("B_XZ").unwrap_or([x, z + 0.2]);
    let mut gm = realm.join(GM, setup.zone, anchor).await;
    let mut a = realm.join(A, setup.zone, [ax, y, az]).await;
    let mut b = realm.join(B, setup.zone, [bx, y, bz]).await;
    stall(realm, setup, &mut a, &mut b, &mut gm).await;
    mall(realm, setup, &mut b, &mut gm).await;
    a.sync(realm).await;
    [a, b]
}

#[tokio::test]
async fn t_mcs_09_m13_exit_bot_session() {
    exercise("T-MCS-09", 130409, prepare, run).await;
}
