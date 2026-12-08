use super::*;
use toml::Value;

const TITLE: &str = "Exit sale";
const PRICE: u64 = 12;

struct Setup {
    zones: [ZoneId; 2],
    item: u32,
    inputs: Inputs,
    title: String,
    price: u64,
}

fn prepare(
    content: &ContentBundle,
    nation: u8,
    inputs: Inputs,
    overlay: &mut Overlay,
) -> Result<Setup, &'static str> {
    let other: Option<ZoneId> = inputs.get("B_ZONE");
    let first = inputs
        .zone(content, nation)
        .find(|zone| Some(*zone) != other)
        .ok_or_else(|| {
            assert!(
                other.is_none() || inputs.get::<ZoneId>("ZONE").is_none(),
                "CS_M13_EXIT_ZONE and CS_M13_EXIT_B_ZONE must differ"
            );
            "no hosted seller zone"
        })?;
    let second = entry_zones(content, nation)
        .find(|zone| *zone != first && other.is_none_or(|id| id == *zone))
        .ok_or_else(|| {
            assert!(
                other.is_none(),
                "CS_M13_EXIT_B_ZONE must be a different available zone"
            );
            "remote trade needs two hosted zones"
        })?;
    let zones = [first, second];
    let selected: Option<u32> = inputs.get("ITEM");
    let item = rows(content, "items")
        .filter(|row| {
            selected.is_none_or(|item| id(*row, "id") == Some(item))
                && tradeable(*row)
                && number(*row, "lifetime").unwrap_or_default() == 0
        })
        .find_map(|row| id(row, "id"))
        .ok_or_else(|| {
            assert!(selected.is_none(), "CS_M13_EXIT_ITEM is unavailable for trade");
            "no tradeable item"
        })?;
    overlay.values(
        content,
        "boards",
        PackRole::Both,
        &[
            ("sale_board.enabled", Value::Boolean(true)),
            ("sale_board.anywhere", Value::Boolean(true)),
        ],
    );
    println!("T-BLS-09 zones={zones:?} item={item}");
    Ok(Setup {
        zones,
        item,
        inputs,
        title: inputs.get("TITLE").unwrap_or_else(|| TITLE.into()),
        price: inputs.get("PRICE").unwrap_or(PRICE),
    })
}

async fn list(
    peer: &mut Peer,
    realm: &Realm,
    seq: u16,
    open: bool,
    owner: CharId,
    setup: &Setup,
) -> SalePost {
    let list = peer
        .before(realm, seq, "SaleBoardList", |msg| match msg {
            ServerMessage::SaleBoardList(list) => Some(list.clone()),
            _ => None,
        })
        .await;
    assert_eq!((list.kind, list.page, list.open), (SaleKind::Sell, 0, open));
    let post = list.posts.into_iter().find(|post| post.owner == owner.0).unwrap();
    assert_eq!(
        (post.name.as_str(), post.title.as_str(), post.price),
        (A, setup.title.as_str(), setup.price)
    );
    post
}

async fn run(realm: &Realm, setup: &Setup) -> [Peer; 2] {
    let [first, second] = setup.zones;
    let mut gm = realm.join(GM, first, realm.anchor(first)).await;
    let at = |zone, suffix| {
        let [x, y, z] = realm.anchor(zone);
        let [x, z] = setup.inputs.coordinates(suffix).unwrap_or([x, z]);
        [x, y, z]
    };
    let mut a = realm.join(A, first, at(first, "A_XZ")).await;
    let mut b = realm.join(B, second, at(second, "B_XZ")).await;
    if let Some(level) = setup.inputs.get("LEVEL") {
        gm.level(realm, &mut a, level).await;
        gm.level(realm, &mut b, level).await;
    }
    let (at, inst) = gm.give(realm, &mut a, setup.item, 1).await;
    let sell_fee = realm.int("sale_board.fees.sell");
    let trade_fee = realm.int("sale_board.trade_fee");
    setup.inputs.check("SELL_FEE", sell_fee);
    setup.inputs.check("TRADE_FEE", trade_fee);
    let a_start = setup.inputs.get("A_COPPER").unwrap_or(sell_fee + 1);
    let b_start = setup.inputs.get("B_COPPER").unwrap_or(trade_fee + setup.price);
    let a_after_fee = a_start
        .checked_sub(sell_fee)
        .expect("insufficient CS_M13_EXIT_A_COPPER");
    let b_after_fee = b_start
        .checked_sub(trade_fee)
        .expect("insufficient CS_M13_EXIT_B_COPPER");
    let b_final = b_after_fee
        .checked_sub(setup.price)
        .expect("insufficient CS_M13_EXIT_B_COPPER for the trade");
    let a_final = a_after_fee.checked_add(setup.price).unwrap();
    gm.money(realm, &mut a, a_start).await;
    gm.money(realm, &mut b, b_start).await;
    let kind = SaleKind::Sell;
    a.bot
        .sale_board_register(SaleBoardRegister {
            seq: 1,
            kind,
            title: setup.title.clone(),
            memo: String::new(),
            price: setup.price,
        })
        .unwrap();
    let fee = a.inventory(realm, InventoryReason::Fee, 1).await;
    assert!(
        fee.money.unwrap_or(a_start) == a_after_fee,
        "sell fee debit differs"
    );
    let owner = a.id;
    let post = list(&mut a, realm, 1, false, owner, setup).await;
    a.ok(realm, 1).await;
    b.bot
        .sale_board_query(SaleBoardQuery {
            seq: 1,
            kind,
            page: 0,
            open: true,
        })
        .unwrap();
    assert_eq!(list(&mut b, realm, 1, true, a.id, setup).await.post, post.post);
    b.ok(realm, 1).await;
    b.bot
        .sale_board_trade(SaleBoardTrade {
            seq: 2,
            kind,
            post: post.post,
            fee: trade_fee,
        })
        .unwrap();
    let fee = b.inventory(realm, InventoryReason::Fee, 2).await;
    assert!(
        fee.money.unwrap_or(b_start) == b_after_fee,
        "remote trade fee debit differs"
    );
    b.before(realm, 2, "TradeState waiting", |msg| {
        matches!(msg, ServerMessage::TradeState(state) if state.state == TradePhase::Waiting).then_some(())
    })
    .await;
    b.ok(realm, 2).await;
    a.receive(realm, "TradeAsked", |msg| match msg {
        ServerMessage::TradeAsked(asked) => {
            assert_eq!((asked.from, asked.name.as_str()), (b.entity, B));
            Some(())
        }
        _ => None,
    })
    .await;
    a.bot.answer_trade(true).unwrap();
    a.trade_state(realm, TradePhase::Open, None).await;
    b.trade_state(realm, TradePhase::Open, None).await;
    a.bot
        .offer_trade(TradeOffer {
            seq: 2,
            at: at.clone(),
            serial: inst.serial,
            count: 1,
        })
        .unwrap();
    a.ok(realm, 2).await;
    b.receive(realm, "remote item offer", |msg| {
        matches!(msg, ServerMessage::TradeOffers(offer) if offer.side == TradeSide::Partner && offer.items.iter().any(|item| item.inst == inst)).then_some(())
    }).await;
    b.bot
        .move_money(MoneyMove {
            seq: 3,
            from: MoneyPlace::Carried,
            to: MoneyPlace::Trade,
            amount: setup.price,
        })
        .unwrap();
    b.ok(realm, 3).await;
    // Each side has received the other offer before either decides.
    a.receive(realm, "remote money offer", |msg| {
        matches!(msg, ServerMessage::TradeOffers(offer) if offer.money == setup.price).then_some(())
    })
    .await;
    a.bot.decide_trade().unwrap();
    b.partner_decided(realm).await;
    b.bot.decide_trade().unwrap();
    let debit = a.inventory(realm, InventoryReason::Trade, 0).await;
    assert!(debit.money == Some(a_final));
    assert!(
        debit
            .changes
            .iter()
            .any(|slot| slot.pos == at && slot.inst.is_none())
    );
    let credit = b.inventory(realm, InventoryReason::Trade, 0).await;
    assert!(credit.money == Some(b_final));
    assert!(
        credit
            .changes
            .iter()
            .any(|slot| slot.inst.as_ref() == Some(&inst))
    );
    for peer in [&mut a, &mut b] {
        peer.trade_state(realm, TradePhase::None, Some(TradeReason::Done))
            .await;
        peer.sync(realm).await;
        assert!(
            !peer
                .trace
                .iter()
                .any(|msg| matches!(msg, ServerMessage::ZoneChange(_) | ServerMessage::EnterWorld(_)))
        );
        assert_eq!(realm.saved(peer).await.zone, peer.zone);
    }
    let rows: Vec<(i64, String, i64)> = realm
        .db
        .prepare("SELECT from_character, to_context, money FROM item_log WHERE kind='fee' ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let context = format!("sale_post:{}", post.post);
    assert!(
        rows == [
            (a.id.0 as i64, context.clone(), sell_fee as i64),
            (b.id.0 as i64, context, trade_fee as i64)
        ],
        "sale board fee audit differs"
    );
    let owner = realm.saved(&a).await;
    let buyer = realm.saved(&b).await;
    assert!((owner.money, buyer.money) == (a_final, b_final));
    assert!(owner.inventory.is_empty());
    assert!(
        buyer.inventory.iter().any(|slot| slot.item.serial == inst.serial
            && slot.item.item == setup.item
            && slot.item.count == 1)
    );
    [a, b]
}

#[tokio::test]
async fn t_bls_09_m13_exit_bot_session() {
    exercise("T-BLS-09", 130609, prepare, run).await;
}
