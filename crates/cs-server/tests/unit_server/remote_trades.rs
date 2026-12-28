//! Remote trades (specs/4F BLS-006): the trade a sale board post opens between characters in
//! different zones, with the trade states, offers, locks and endings of ISV-074 to ISV-077.

use cs_bot::proto::{
    ItemCode, MoneyMove, MoneyPlace, Pos, SaleBoardQuery, SaleBoardRegister, SaleBoardTrade, SaleKind,
    TradeOffer, TradePartner, TradePhase, TradeReason, TradeState,
};

use super::*;

/// A sale board usable anywhere (fees: 7 to register, 9 to trade), two item rows, an NPC with a
/// menu at (6, 5), and `trade` as the profile's `[trade]` table.
fn remote_content(trade: &str) -> Content {
    Content::new()
        .file(
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n\
             [parts]\nvalues = ['looks', 'items', 'boards']\n",
        )
        .file(
            "profile/boards.toml",
            "[sale_board]\nenabled = true\nprice_max = 50\nfees.sell = 7\ntrade_fee = 9\n",
        )
        .file("profile/world/boards.toml", "[sale_board]\nanywhere = true\n")
        .file("profile/items.toml", &format!("[trade]\n{trade}"))
        .file(
            "tables/items.toml",
            "[[row]]\nid = 2001\nname = 'items.ration'\nstack_max = 8\n\
             [[row]]\nid = 2002\nname = 'items.lamp'\n",
        )
        .rules("return { regen = function() return {hp = 0, mp = 0} end }")
        .templates("[[row]]\nid = 1\nkind = 'npc'\n")
        .combat("[[row]]\nid = 1\nmenu = 1\n")
        .file(
            "tables/npc_menus.toml",
            "[[row]]\nid = 1\nchoices = [{control = 'sell', action = 'sale_board', arg = 1}]\n",
        )
        .zone("[[spawn]]\ntemplate = 1\nposition = [6.0, 0.0, 5.0]\nheading = 0.0\n")
}

/// The two sides of a remote trade: the post's owner in zone 1 (100 money; serial 351, 3 of
/// item 2001, at bag place 0 and serial 352, item 2002, at place 1) and the buyer, a GM in
/// zone 2 (50 money), each with its entity.
struct Sides {
    world: World,
    owner_id: CharId,
    buyer_id: CharId,
    owner: Bot,
    owner_entity: EntityId,
    buyer: Bot,
    buyer_entity: EntityId,
    npc: EntityId,
}

async fn sides() -> Sides {
    sides_with("ask_interval = 0.0\n").await
}

/// [`sides`] with `trade` as the profile's `[trade]` table.
async fn sides_with(trade: &str) -> Sides {
    sides_on(remote_content(trade)).await
}

/// [`sides`] on `content`.
async fn sides_on(content: Content) -> Sides {
    let world = World::start(content).await;
    let owner_id = world
        .player(
            Seed::new("Owner")
                .at(7.0, 4.0)
                .money(100)
                .items(vec![instance(1, 0, 351, 2001, 3), instance(1, 1, 352, 2002, 1)]),
        )
        .await;
    let buyer_id = world
        .player(Seed {
            zone: 2,
            ..Seed::new("Buyer").money(50).gm(GmLevel::GameMaster)
        })
        .await;
    let (owner, owner_entity, entry) = world.join("Owner", owner_id).await;
    let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
    let (buyer, buyer_entity, _) = world.join("Buyer", buyer_id).await;
    Sides {
        world,
        owner_id,
        buyer_id,
        owner,
        owner_entity,
        buyer,
        buyer_entity,
        npc,
    }
}

/// The result code of `bot`'s request `seq`.
async fn result(bot: &mut Bot, seq: u16) -> ItemCode {
    message(bot, |message| match message {
        ServerMessage::ItemResult(result) if result.seq == seq => Some(result.code),
        _ => None,
    })
    .await
}

/// The next `TradeState` `bot` is sent.
async fn state(bot: &mut Bot) -> TradeState {
    message(bot, |message| match message {
        ServerMessage::TradeState(state) => Some(state),
        _ => None,
    })
    .await
}

/// The trade messages `bot` is sent through its `ItemResult` `seq`: `offers <side> <money>
/// [<index>:<serial>x<count>]`, `state <phase> <decided self> <decided partner>`, `result`.
async fn trade_messages(bot: &mut Bot, seq: u16) -> Vec<String> {
    until(
        bot,
        |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == seq),
    )
    .await
    .iter()
    .filter_map(|message| match message {
        ServerMessage::TradeOffers(offers) => Some(offers_line(offers)),
        ServerMessage::TradeState(state) => Some(format!(
            "state {:?} {} {}",
            state.state, state.decided_self, state.decided_partner
        )),
        ServerMessage::ItemResult(result) => Some(format!("result {:?}", result.code)),
        _ => None,
    })
    .collect()
}

fn offers_line(offers: &cs_bot::proto::TradeOffers) -> String {
    let items: Vec<_> = offers
        .items
        .iter()
        .map(|entry| format!("{}:{}x{}", entry.index, entry.inst.serial, entry.inst.count))
        .collect();
    format!("offers {:?} {} {items:?}", offers.side, offers.money)
}

/// The next `TradeOffers` `bot` is sent, as [`offers_line`] writes it.
async fn offers(bot: &mut Bot) -> String {
    message(bot, |message| match message {
        ServerMessage::TradeOffers(offers) => Some(offers_line(&offers)),
        _ => None,
    })
    .await
}

fn partner(entity: EntityId, name: &str) -> Option<TradePartner> {
    Some(TradePartner {
        id: entity,
        name: name.to_owned(),
    })
}

/// The owner registers a post (seq 1) and the buyer reads the board (seq 1): the post's id.
async fn post(s: &mut Sides) -> u32 {
    zone_barrier(&mut s.owner, s.owner_entity).await;
    s.owner
        .sale_board_register(SaleBoardRegister {
            seq: 1,
            kind: SaleKind::Sell,
            title: "Ration".to_owned(),
            memo: String::new(),
            price: 20,
        })
        .unwrap();
    assert_eq!(result(&mut s.owner, 1).await, ItemCode::Ok);
    zone_barrier(&mut s.buyer, s.buyer_entity).await;
    s.buyer
        .sale_board_query(SaleBoardQuery {
            seq: 1,
            kind: SaleKind::Sell,
            page: 0,
            open: false,
        })
        .unwrap();
    let post = message(&mut s.buyer, |message| match message {
        ServerMessage::SaleBoardList(list) => Some(list.posts[0].post),
        _ => None,
    })
    .await;
    assert_eq!(result(&mut s.buyer, 1).await, ItemCode::Ok);
    post
}

/// `bot`'s `SaleBoardTrade` `seq` on `post` with the profile's fee.
fn board_trade(bot: &Bot, seq: u16, post: u32) {
    bot.sale_board_trade(SaleBoardTrade {
        seq,
        kind: SaleKind::Sell,
        post,
        fee: 9,
    })
    .unwrap();
}

/// The owner registers a post; the buyer asks to trade on it (seq 2, paying the fee: 41 left).
/// Ends with the owner asked and the buyer waiting, each having been sent the other as partner.
/// Gives the post.
async fn ask(s: &mut Sides) -> u32 {
    let post = post(s).await;
    board_trade(&s.buyer, 2, post);
    let waiting = state(&mut s.buyer).await;
    assert_eq!(
        (waiting.state, waiting.partner),
        (TradePhase::Waiting, partner(s.owner_entity, "Owner"))
    );
    assert_eq!(result(&mut s.buyer, 2).await, ItemCode::Ok);
    let asked = state(&mut s.owner).await;
    assert_eq!(
        (asked.state, asked.partner),
        (TradePhase::Asked, partner(s.buyer_entity, "Buyer"))
    );
    message(&mut s.owner, |message| match message {
        ServerMessage::TradeAsked(asked) => Some(asked),
        _ => None,
    })
    .await;
    post
}

/// [`ask`], then the owner accepts: both are sent `TradeState { open }` naming the other.
async fn open(s: &mut Sides) {
    ask(s).await;
    s.owner.answer_trade(true).unwrap();
    for (bot, other, name) in [
        (&mut s.owner, s.buyer_entity, "Buyer"),
        (&mut s.buyer, s.owner_entity, "Owner"),
    ] {
        let open = state(bot).await;
        assert_eq!(
            (
                open.state,
                open.partner,
                open.decided_self,
                open.decided_partner,
                open.reason
            ),
            (TradePhase::Open, partner(other, name), false, false, None)
        );
    }
}

/// BLS-006 with ISV-074, ISV-075, ISV-076 and ISV-077: in a remote trade each offer change sends
/// `TradeOffers` for that side to both (and no `TradeState` while nobody has decided); a decision
/// sends both `TradeState { open }` with the sender's and the partner's decision; a change after
/// it clears the decision; a cancel sends both `TradeState { none, cancelled }` with no partner
/// and no decision, and nothing moves.
#[tokio::test]
async fn bls_006_isv_076_remote_offers_and_decisions_reach_both_sides() {
    let _timed = Timed::start("bls_006_remote_offers");
    let mut s = sides().await;
    open(&mut s).await;
    // An answer to an open trade is out of state, and ignored.
    s.owner.answer_trade(false).unwrap();
    zone_barrier(&mut s.owner, s.owner_entity).await;

    s.buyer
        .move_money(MoneyMove {
            seq: 3,
            from: MoneyPlace::Carried,
            to: MoneyPlace::Trade,
            amount: 12,
        })
        .unwrap();
    assert_eq!(
        trade_messages(&mut s.buyer, 3).await,
        ["offers Own 12 []", "result Ok"]
    );
    assert_eq!(offers(&mut s.owner).await, "offers Partner 12 []");
    s.owner
        .offer_trade(TradeOffer {
            seq: 2,
            at: Pos { area: 1, index: 0 },
            serial: 351,
            count: 2,
        })
        .unwrap();
    assert_eq!(
        trade_messages(&mut s.owner, 2).await,
        ["offers Own 0 [\"0:351x2\"]", "result Ok"]
    );
    assert_eq!(offers(&mut s.buyer).await, "offers Partner 0 [\"0:351x2\"]");

    // The owner decides: each is told both decisions.
    s.owner.decide_trade().unwrap();
    let decided = state(&mut s.owner).await;
    assert_eq!(
        (decided.state, decided.decided_self, decided.decided_partner),
        (TradePhase::Open, true, false)
    );
    let decided = state(&mut s.buyer).await;
    assert_eq!(
        (decided.state, decided.decided_self, decided.decided_partner),
        (TradePhase::Open, false, true)
    );
    // The buyer's change clears it (trade.change_clears_decision, true by default).
    s.buyer
        .move_money(MoneyMove {
            seq: 4,
            from: MoneyPlace::Carried,
            to: MoneyPlace::Trade,
            amount: 1,
        })
        .unwrap();
    assert_eq!(
        trade_messages(&mut s.buyer, 4).await,
        ["offers Own 13 []", "state Open false false", "result Ok"]
    );
    assert_eq!(offers(&mut s.owner).await, "offers Partner 13 []");
    let cleared = state(&mut s.owner).await;
    assert_eq!((cleared.decided_self, cleared.decided_partner), (false, false));

    // Decided again, then the buyer cancels: none for both, without a partner or a decision.
    s.owner.decide_trade().unwrap();
    assert!(state(&mut s.owner).await.decided_self);
    assert!(state(&mut s.buyer).await.decided_partner);
    s.buyer.cancel_trade().unwrap();
    for bot in [&mut s.owner, &mut s.buyer] {
        let ended = state(bot).await;
        assert_eq!(
            (
                ended.state,
                ended.partner,
                ended.decided_self,
                ended.decided_partner,
                ended.reason
            ),
            (TradePhase::None, None, false, false, Some(TradeReason::Cancelled))
        );
    }
    let report = gm(&mut s.buyer, "inventory").await;
    assert!(report.starts_with("Buyer inventory (money 41)"), "{report}");
    drop((s.owner, s.buyer));
    s.world.end().await;
}

/// ISV-030 step 4 and ISV-075 for a remote trade: an open remote trade locks only the places it
/// offers and the money it offers. A server-side take from the offered place is `busy` while one
/// from another place goes ahead, and a GM money change may not leave less than the offered money.
#[tokio::test]
async fn isv_030_075_an_open_remote_trade_locks_only_its_offered_places_and_money() {
    let _timed = Timed::start("isv_030_075_remote_locks");
    let mut s = sides().await;
    open(&mut s).await;
    s.owner
        .offer_trade(TradeOffer {
            seq: 2,
            at: Pos { area: 1, index: 0 },
            serial: 351,
            count: 1,
        })
        .unwrap();
    assert_eq!(result(&mut s.owner, 2).await, ItemCode::Ok);
    s.buyer
        .move_money(MoneyMove {
            seq: 3,
            from: MoneyPlace::Carried,
            to: MoneyPlace::Trade,
            amount: 12,
        })
        .unwrap();
    assert_eq!(result(&mut s.buyer, 3).await, ItemCode::Ok);
    // All of the carried money (41 after the fee) may be offered, and not a coin more.
    for (seq, amount, code) in [(4, 30, ItemCode::NotEnoughMoney), (5, 29, ItemCode::Ok)] {
        s.buyer
            .move_money(MoneyMove {
                seq,
                from: MoneyPlace::Carried,
                to: MoneyPlace::Trade,
                amount,
            })
            .unwrap();
        assert_eq!(result(&mut s.buyer, seq).await, code, "{amount}");
    }

    let server = s.world.server();
    assert_eq!(
        server
            .take_items_for_test(WORLD, 1, s.owner_id, 351, 1, None)
            .await,
        ItemCode::Busy,
        "the offered place is locked"
    );
    assert_eq!(
        server
            .take_items_for_test(WORLD, 1, s.owner_id, 352, 1, None)
            .await,
        ItemCode::Ok,
        "a place not offered is not"
    );
    let refused = gm_reply(&mut s.buyer, "money 40").await;
    assert!(!refused.ok, "{refused:?}");
    assert_eq!(gm(&mut s.buyer, "money 41").await, "Buyer: money set to 41");
    s.buyer.cancel_trade().unwrap();
    assert_eq!(state(&mut s.owner).await.reason, Some(TradeReason::Cancelled));
    assert_eq!(state(&mut s.buyer).await.reason, Some(TradeReason::Cancelled));
    drop((s.owner, s.buyer));
    s.world.end().await;
}

/// NQS-002 with ISV-030 step 3 and ISV-074 for a remote trade: only an open trade is trading. The
/// asked owner of a pending remote ask may still interact with an NPC (its menu opens), and its
/// `TradeDecide` before the trade opens is ignored (ISV-074: decide applies only to open); the
/// acceptance closes that window, and in the open trade the same `Interact` is refused silently.
#[tokio::test]
async fn nqs_002_a_pending_remote_ask_is_not_trading_and_an_open_one_is() {
    let _timed = Timed::start("nqs_002_remote_pending");
    let mut s = sides().await;
    ask(&mut s).await;
    s.owner.interact(s.npc).unwrap();
    message(&mut s.owner, |message| match message {
        ServerMessage::NpcMenu(menu) => Some(menu),
        _ => None,
    })
    .await;
    // A decision before the trade opens is out of state, and ignored.
    s.owner.decide_trade().unwrap();
    s.owner.answer_trade(true).unwrap();
    for bot in [&mut s.owner, &mut s.buyer] {
        let open = state(bot).await;
        assert_eq!(
            (open.state, open.decided_self, open.decided_partner),
            (TradePhase::Open, false, false)
        );
    }
    zone_barrier(&mut s.owner, s.owner_entity).await;
    s.owner.interact(s.npc).unwrap();
    let seen = zone_barrier(&mut s.owner, s.owner_entity).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::NpcMenu(_))),
        "{seen:?}"
    );
    drop((s.owner, s.buyer));
    s.world.end().await;
}

/// BLS-006 with ISV-074: the ask of a remote trade checks that its target is a live character
/// and passes `trade_allowed` (`not_allowed`, here `trade.cross_nation` false and another
/// nation's asker), and nothing is taken when it fails.
#[tokio::test]
async fn bls_006_isv_074_a_remote_ask_needs_a_live_owner_and_trade_allowed() {
    let _timed = Timed::start("bls_006_remote_ask_checks");
    let mut s = sides_with("ask_interval = 0.0\ncross_nation = false\n").await;
    let stranger_id = s
        .world
        .player(Seed {
            zone: 2,
            nation: 2,
            ..Seed::new("Stranger").at(7.0, 4.0).money(50)
        })
        .await;
    let (mut stranger, stranger_entity, _) = s.world.join("Stranger", stranger_id).await;
    let post = post(&mut s).await;

    zone_barrier(&mut stranger, stranger_entity).await;
    board_trade(&stranger, 1, post);
    assert_eq!(result(&mut stranger, 1).await, ItemCode::NotAllowed);
    assert_eq!(s.world.saved(stranger_id).await.money, 50);

    s.world.zone(CombatTestCommand::Kill(s.owner_entity)).await;
    zone_barrier(&mut s.buyer, s.buyer_entity).await;
    board_trade(&s.buyer, 2, post);
    assert_eq!(result(&mut s.buyer, 2).await, ItemCode::NotAllowed);
    assert_eq!(s.world.saved(s.buyer_id).await.money, 50);
    drop((s.owner, s.buyer, stranger));
    s.world.end().await;
}

/// ISV-074 for a remote trade: only the asked character answers and `TradeDecide` applies only
/// to an open trade (the asker's answer and the owner's early decision are ignored); an ask from a
/// waiting character returns its current state; a decline returns both to none (`declined`); and
/// the asker may not ask again within `trade.ask_interval` (`busy`, no fee taken).
#[tokio::test]
async fn isv_074_a_remote_ask_ignores_out_of_turn_requests_and_keeps_its_interval() {
    let _timed = Timed::start("isv_074_remote_turns");
    let mut s = sides_with("ask_interval = 10.0\n").await;
    let post = ask(&mut s).await;

    s.buyer.answer_trade(true).unwrap();
    s.owner.decide_trade().unwrap();
    zone_barrier(&mut s.owner, s.owner_entity).await;
    zone_barrier(&mut s.buyer, s.buyer_entity).await;
    s.buyer.ask_trade(s.owner_entity).unwrap();
    let current = state(&mut s.buyer).await;
    assert_eq!(
        (current.state, current.partner, current.reason),
        (TradePhase::Waiting, partner(s.owner_entity, "Owner"), None)
    );
    zone_barrier(&mut s.buyer, s.buyer_entity).await;

    s.owner.answer_trade(false).unwrap();
    for bot in [&mut s.owner, &mut s.buyer] {
        let ended = state(bot).await;
        assert_eq!(
            (ended.state, ended.decided_self, ended.reason),
            (TradePhase::None, false, Some(TradeReason::Declined))
        );
    }
    zone_barrier(&mut s.buyer, s.buyer_entity).await;
    board_trade(&s.buyer, 3, post);
    assert_eq!(result(&mut s.buyer, 3).await, ItemCode::Busy);
    let report = gm(&mut s.buyer, "inventory").await;
    assert!(report.starts_with("Buyer inventory (money 41)"), "{report}");
    drop((s.owner, s.buyer));
    s.world.end().await;
}

/// ISV-074 for a remote trade: the ask's `trade.ask_interval` runs on the zone's tick clock, the
/// one its re-ask is checked on, so with an interval of 0 a re-ask right after a declined ask
/// (no tick run between them) is not `busy`: it asks the owner again and takes the fee again.
#[tokio::test]
async fn isv_074_a_remote_re_ask_with_no_interval_is_not_busy_before_a_tick() {
    let _timed = Timed::start("isv_074_remote_re_ask");
    let mut s = sides().await;
    let post = ask(&mut s).await;
    s.owner.answer_trade(false).unwrap();
    for bot in [&mut s.owner, &mut s.buyer] {
        let ended = state(bot).await;
        assert_eq!(
            (ended.state, ended.reason),
            (TradePhase::None, Some(TradeReason::Declined))
        );
    }
    zone_barrier(&mut s.buyer, s.buyer_entity).await;
    board_trade(&s.buyer, 3, post);
    assert_eq!(
        trade_messages(&mut s.buyer, 3).await,
        ["state Waiting false false", "result Ok"]
    );
    let asked = state(&mut s.owner).await;
    assert_eq!(
        (asked.state, asked.partner),
        (TradePhase::Asked, partner(s.buyer_entity, "Buyer"))
    );
    let report = gm(&mut s.buyer, "inventory").await;
    assert!(report.starts_with("Buyer inventory (money 32)"), "{report}");
    drop((s.owner, s.buyer));
    s.world.end().await;
}

/// ISV-074 for a remote trade: no answer within `trade.answer_timeout` returns both to none
/// (`cancelled`). The asker's own request after the deadline ends it, then is handled as from a
/// character in no trade: a `TradeAsk` for a character in another zone is refused.
#[tokio::test]
async fn isv_074_an_unanswered_remote_ask_ends_cancelled_at_its_deadline() {
    let _timed = Timed::start("isv_074_remote_deadline");
    let mut s = sides_with("ask_interval = 0.0\nanswer_timeout = 5.0\n").await;
    ask(&mut s).await;
    paused(async {
        tokio::time::advance(Duration::from_secs(6)).await;
        s.buyer.ask_trade(s.owner_entity).unwrap();
        for bot in [&mut s.buyer, &mut s.owner] {
            let ended = state(bot).await;
            assert_eq!(
                (ended.state, ended.reason),
                (TradePhase::None, Some(TradeReason::Cancelled))
            );
        }
        let refused = state(&mut s.buyer).await;
        assert_eq!(refused.state, TradePhase::None);
        assert!(refused.reason.is_some(), "{refused:?}");
    })
    .await;
    drop((s.owner, s.buyer));
    s.world.end().await;
}

/// BLS-006 with ISV-074: a character in a trade is busy for another ask, so a buyer waiting on one
/// post's remote ask that asks on a second owner's post is answered `busy` and pays no second fee
/// (`trade.ask_interval` is 0, so only the pending ask refuses it).
#[tokio::test]
async fn bls_006_isv_074_a_buyer_with_a_pending_remote_ask_is_busy_for_another() {
    let _timed = Timed::start("bls_006_remote_pending_busy");
    let mut s = sides().await;
    let second_id = s.world.player(Seed::new("Second").at(7.5, 4.0).money(100)).await;
    let (mut second, second_entity, _) = s.world.join("Second", second_id).await;
    ask(&mut s).await;
    zone_barrier(&mut second, second_entity).await;
    second
        .sale_board_register(SaleBoardRegister {
            seq: 1,
            kind: SaleKind::Sell,
            title: "Lamp".to_owned(),
            memo: String::new(),
            price: 30,
        })
        .unwrap();
    assert_eq!(result(&mut second, 1).await, ItemCode::Ok);
    zone_barrier(&mut s.buyer, s.buyer_entity).await;
    s.buyer
        .sale_board_query(SaleBoardQuery {
            seq: 3,
            kind: SaleKind::Sell,
            page: 0,
            open: false,
        })
        .unwrap();
    let posts = message(&mut s.buyer, |message| match message {
        ServerMessage::SaleBoardList(list) => Some(list.posts),
        _ => None,
    })
    .await;
    assert_eq!(result(&mut s.buyer, 3).await, ItemCode::Ok);
    let lamp = posts.iter().find(|post| post.title == "Lamp").unwrap().post;

    board_trade(&s.buyer, 4, lamp);
    assert_eq!(result(&mut s.buyer, 4).await, ItemCode::Busy);
    let report = gm(&mut s.buyer, "inventory").await;
    assert!(report.starts_with("Buyer inventory (money 41)"), "{report}");
    drop((s.owner, s.buyer, second));
    s.world.end().await;
}

/// BLS-006 with ISV-074 and specs/4D MCS-006: a remote ask, like a local one, is `busy` when the
/// post's owner has a stall (here still being set up), and nothing is taken.
#[tokio::test]
async fn bls_006_isv_074_a_remote_ask_to_an_owner_with_a_stall_is_busy() {
    use cs_bot::proto::StallOpen;

    let _timed = Timed::start("bls_006_remote_stall");
    let content = remote_content("ask_interval = 0.0\n")
        .file(
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n\
             [parts]\nvalues = ['looks', 'items', 'boards', 'interest', 'stalls', 'stalls_world']\n",
        )
        .file("profile/interest.toml", "region_size = 8.0\nradius = 1\n")
        .file(
            "profile/stalls.toml",
            "[stall]\nplaces = 4\ntitle_max = 8\nprice_max = 100\nrange = 8.0\n",
        )
        .file(
            "profile/world/stalls.toml",
            "[stall]\nstyles = [{style = 7, board = 2}]\n",
        )
        .rules(
            "return {
                regen = function() return {hp = 0, mp = 0} end,
                stall_allowed = function(c) return {code = 'ok'} end,
                stall_style = function(c) return 7 end,
            }",
        );
    let mut s = sides_on(content).await;
    let post = post(&mut s).await;
    s.owner.stall_open(StallOpen { seq: 2 }).unwrap();
    assert_eq!(result(&mut s.owner, 2).await, ItemCode::Ok);
    zone_barrier(&mut s.buyer, s.buyer_entity).await;
    board_trade(&s.buyer, 2, post);
    assert_eq!(result(&mut s.buyer, 2).await, ItemCode::Busy);
    assert_eq!(s.world.saved(s.buyer_id).await.money, 50);
    drop((s.owner, s.buyer));
    s.world.end().await;
}
